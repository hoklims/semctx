use super::graph_predicates::validate_markdown_record_baseline;
use crate::anchored_local_read::same_snapshot;
use crate::index_v2_shared::projected_generation_metadata;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
use rustix::io::Errno;
use semctx_index_snapshot::{decode_markdown_relation_rows, read_immutable_checkpointed_index};
use semctx_index_write::{
    FirstIndexWorkspace, IndexGeneration, IndexSnapshot, read_checkpointed_generation_for_replace,
};
use semctx_sql_index::{
    PreparedIndex, capture, prepare_clean_markdown_relations, revalidate_markdown_relation_inputs,
};
use semctx_verification_state_native::{
    PriorBaseline, capture_recordable_git_observation, replace_baseline_if,
};
use serde_json::Value;
use std::error::Error;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

pub(super) struct Repeat<'a> {
    anchor: &'a FirstIndexWorkspace,
    baseline: &'a PriorBaseline,
    generation: IndexGeneration,
    database: OwnedFd,
    git: &'a (Value, Vec<u8>),
    sources: &'a Value,
    prepared: &'a PreparedIndex,
}

impl<'a> Repeat<'a> {
    pub(super) fn capture(
        anchor: &'a FirstIndexWorkspace,
        baseline: &'a PriorBaseline,
        git: &'a (Value, Vec<u8>),
        sources: &'a Value,
        prepared: &'a PreparedIndex,
    ) -> Result<Self, Box<dyn Error>> {
        let database = open_database(anchor)?;
        let root = anchor.root_path();
        let generation = read_generation(anchor, &database)?;
        let indexed_at = generation
            .metadata()
            .get("indexed_at")
            .ok_or("missing prior index timestamp")?;
        if !crate::index_v2_shared::canonical_recorded_time(indexed_at) {
            return Err("invalid prior Markdown index timestamp".into());
        }
        let prior = prepare_clean_markdown_relations(
            root,
            sources,
            indexed_at,
            prepared.seal["toolVersion"]
                .as_str()
                .ok_or("missing tool version")?,
        )?;
        check_generation(&generation, &prior)?;
        validate_markdown_record_baseline(root, git, sources, &prior, baseline.bytes())?;
        let repeat = Self {
            anchor,
            baseline,
            generation,
            database,
            git,
            sources,
            prepared,
        };
        repeat.revalidate()?;
        Ok(repeat)
    }

    pub(super) fn replace_index(&self, snapshot: &IndexSnapshot) -> Result<(), Box<dyn Error>> {
        require_sidecars_absent(self.anchor, Sidecars::All)?;
        self.anchor
            .replace_existing_if(&self.generation, snapshot, || {
                let workspace = self.anchor.current_workspace()?;
                let journal = statat(workspace, "semctx.db-journal", AtFlags::SYMLINK_NOFOLLOW)?;
                if FileType::from_raw_mode(journal.st_mode) != FileType::RegularFile {
                    return Err(
                        "expected ordinary Markdown rollback journal during replacement".into(),
                    );
                }
                self.revalidate()?;
                require_sidecars_absent(self.anchor, Sidecars::Wal)?;
                let current = statat(workspace, "semctx.db-journal", AtFlags::SYMLINK_NOFOLLOW)?;
                if !same_snapshot(&journal, &current) {
                    return Err("Markdown rollback journal changed during replacement".into());
                }
                Ok(())
            })
    }

    pub(super) fn replace_baseline(&self, input: &str) -> io::Result<()> {
        let root = self.anchor.root_path();
        require_sidecars_absent(self.anchor, Sidecars::All)?;
        replace_baseline_if(root, self.baseline, input, || {
            self.revalidate()
                .and_then(|()| read_generation(self.anchor, &self.database))
                .and_then(|generation| check_generation(&generation, self.prepared).map(|_| ()))
                .and_then(|()| {
                    require_sidecars_absent(self.anchor, Sidecars::All).map_err(Into::into)
                })
                .map_err(|error| io::Error::other(error.to_string()))
        })
    }

    fn revalidate(&self) -> Result<(), Box<dyn Error>> {
        let root = self.anchor.root_path();
        if &capture_recordable_git_observation(root)? != self.git || &capture(root)? != self.sources
        {
            return Err("Markdown inputs changed before replacement".into());
        }
        revalidate_markdown_relation_inputs(root, self.sources, self.prepared)?;
        self.baseline.revalidate(root)?;
        require_database_identity(self.anchor, &self.database).map(|_| ())
    }
}

pub(super) fn check_complete_generation(
    root: &Path,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let database = open_database(&anchor)?;
    check_held_generation(&anchor, &database, prepared)
}

pub(super) fn check_held_generation(
    anchor: &FirstIndexWorkspace,
    database: &OwnedFd,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    check_generation(&read_generation(anchor, database)?, prepared)
}

pub(super) fn check_generation(
    generation: &IndexGeneration,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let expected = projected_generation_metadata(prepared)?;
    if expected.len() != 10 || generation.metadata() != &expected {
        return Err(
            "the analyzed Markdown index metadata changed before verification state publication"
                .into(),
        );
    }
    let raw = generation.raw_repository_rows()?;
    let rows = decode_markdown_relation_rows(raw.nodes, raw.edges, raw.evidence, raw.claims)?;
    if semctx_index_publication::repository_facts_hash(&rows)?
        != prepared.seal["repositoryGraphHash"]
    {
        return Err(
            "the analyzed Markdown index facts changed before verification state publication"
                .into(),
        );
    }
    Ok(rows)
}

pub(crate) fn open_database(anchor: &FirstIndexWorkspace) -> io::Result<OwnedFd> {
    let database = openat(
        anchor.current_workspace()?,
        "semctx.db",
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?;
    if FileType::from_raw_mode(fstat(&database)?.st_mode) != FileType::RegularFile {
        return Err(io::Error::other(
            "expected ordinary prior Markdown database",
        ));
    }
    Ok(database)
}

pub(crate) fn read_generation(
    anchor: &FirstIndexWorkspace,
    database: &OwnedFd,
) -> Result<IndexGeneration, Box<dyn Error>> {
    require_sidecars_absent(anchor, Sidecars::All)?;
    let before = require_database_identity(anchor, database)?;
    let generation = read_immutable_checkpointed_index(
        anchor.root_path(),
        read_checkpointed_generation_for_replace,
    )?;
    let after = require_database_identity(anchor, database)?;
    if !same_snapshot(&before, &after) {
        return Err("Markdown database changed during generation observation".into());
    }
    require_sidecars_absent(anchor, Sidecars::All)?;
    Ok(generation)
}

pub(crate) fn require_database_identity(
    anchor: &FirstIndexWorkspace,
    database: &OwnedFd,
) -> Result<rustix::fs::Stat, Box<dyn Error>> {
    let named = statat(
        anchor.current_workspace()?,
        "semctx.db",
        AtFlags::SYMLINK_NOFOLLOW,
    )?;
    let original = fstat(database)?;
    if !same_snapshot(&named, &original) {
        return Err("Markdown database identity changed before replacement".into());
    }
    Ok(original)
}

pub(super) enum Sidecars {
    All,
    Wal,
}

pub(super) fn require_sidecars_absent(
    anchor: &FirstIndexWorkspace,
    sidecars: Sidecars,
) -> io::Result<()> {
    let workspace = anchor.current_workspace()?;
    let names = match sidecars {
        Sidecars::All => ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"].as_slice(),
        Sidecars::Wal => ["semctx.db-wal", "semctx.db-shm"].as_slice(),
    };
    for name in names {
        match statat(workspace, *name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => (),
            Err(error) => return Err(error.into()),
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "Markdown database sidecar {name} is present"
                )));
            }
        }
    }
    Ok(())
}
