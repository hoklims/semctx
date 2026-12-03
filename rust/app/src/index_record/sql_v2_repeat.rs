use crate::anchored_local_read::{RetainedInput, same_snapshot};
use rustix::fs::{AtFlags, FileType, statat};
use semctx_index_publication::EmptySemanticRead;
use semctx_index_write::{FirstIndexWorkspace, IndexGeneration, IndexSnapshot};
use semctx_sql_index::{PreparedIndex, capture_sql_v2_first, prepare_index};
use semctx_verification_state_native::{
    PriorBaseline, capture_recordable_git_observation, replace_baseline_if,
    verification_state_bytes,
};
use serde_json::Value;
use std::error::Error;
use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;

use super::deprecated_repeat::{
    Sidecars, open_database, read_generation, require_database_identity, require_sidecars_absent,
};
use super::{recording_input, validate_sql_v2_generation};

pub(super) fn check_generation(
    root: &std::path::Path,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let database = open_database(&anchor)?;
    let generation = read_generation(&anchor, &database)?;
    validate_sql_v2_generation(
        generation.metadata(),
        generation.raw_repository_rows()?,
        prepared,
    )
}

pub(super) struct Repeat<'a> {
    anchor: &'a FirstIndexWorkspace,
    baseline: &'a PriorBaseline,
    generation: IndexGeneration,
    database: OwnedFd,
    git: &'a (Value, Vec<u8>),
    sources: &'a Value,
    prepared: &'a PreparedIndex,
    config: RetainedInput,
    semantic: EmptySemanticRead,
}

impl<'a> Repeat<'a> {
    pub(super) fn capture(
        anchor: &'a FirstIndexWorkspace,
        baseline: &'a PriorBaseline,
        git: &'a (Value, Vec<u8>),
        sources: &'a Value,
        prepared: &'a PreparedIndex,
    ) -> Result<Self, Box<dyn Error>> {
        let workspace = anchor.current_workspace()?;
        let config = RetainedInput::open(workspace, OsStr::new("config.json"))?;
        let semantic = EmptySemanticRead::observe_at(workspace)
            .map_err(|_| "unsupported SQL v2 semantic inputs")?;
        let database = open_database(anchor)?;
        let generation = read_generation(anchor, &database)?;
        let timestamp = generation
            .metadata()
            .get("indexed_at")
            .filter(|time| crate::index_read::canonical_recorded_time(time))
            .ok_or("missing prior SQL v2 indexed time")?;
        let prior = prepare_index(
            anchor.root_path(),
            sources,
            timestamp,
            prepared.seal["toolVersion"]
                .as_str()
                .ok_or("missing tool version")?,
        )?;
        let rows = validate_sql_v2_generation(
            generation.metadata(),
            generation.raw_repository_rows()?,
            &prior,
        )?;
        let report =
            semctx_verify_diff::compute_globs_v2_clean_diff(&git.1, &rows, &sources["config"])?;
        if report["verdict"] != "PASS"
            || verification_state_bytes(&recording_input(
                &git.0, &git.0, &git.0, &report, timestamp,
            ))? != baseline.bytes()
            || sources["sqlV2RawConfig"].as_str().map(str::as_bytes)
                != Some(config.bytes.as_slice())
        {
            return Err("unsupported prior SQL v2 evidence".into());
        }
        let repeat = Self {
            anchor,
            baseline,
            generation,
            database,
            git,
            sources,
            prepared,
            config,
            semantic,
        };
        repeat.revalidate()?;
        Ok(repeat)
    }

    pub(super) fn replace_index(&self, snapshot: &IndexSnapshot) -> Result<(), Box<dyn Error>> {
        self.replace_index_with(snapshot, || Ok(()))
    }

    pub(super) fn replace_index_with(
        &self,
        snapshot: &IndexSnapshot,
        after_stage: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        require_sidecars_absent(self.anchor, Sidecars::All)?;
        self.anchor
            .replace_existing_if(&self.generation, snapshot, || {
                let workspace = self.anchor.current_workspace()?;
                let journal = statat(workspace, "semctx.db-journal", AtFlags::SYMLINK_NOFOLLOW)?;
                if FileType::from_raw_mode(journal.st_mode) != FileType::RegularFile {
                    return Err("expected ordinary SQL v2 rollback journal".into());
                }
                after_stage()?;
                self.revalidate()?;
                require_sidecars_absent(self.anchor, Sidecars::Wal)?;
                let current = statat(workspace, "semctx.db-journal", AtFlags::SYMLINK_NOFOLLOW)?;
                if !same_snapshot(&journal, &current) {
                    return Err("SQL v2 rollback journal changed during replacement".into());
                }
                Ok(())
            })
    }

    pub(super) fn replace_baseline(&self, input: &str) -> io::Result<()> {
        self.replace_baseline_with(input, || Ok(()))
    }

    pub(super) fn replace_baseline_with(
        &self,
        input: &str,
        after_generation: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> io::Result<()> {
        replace_baseline_if(self.anchor.root_path(), self.baseline, input, || {
            let validate = || -> Result<(), Box<dyn Error>> {
                self.revalidate()?;
                let before = require_database_identity(self.anchor, &self.database)?;
                let generation = read_generation(self.anchor, &self.database)?;
                validate_sql_v2_generation(
                    generation.metadata(),
                    generation.raw_repository_rows()?,
                    self.prepared,
                )?;
                after_generation()?;
                self.revalidate_local()?;
                require_sidecars_absent(self.anchor, Sidecars::All)?;
                let after = require_database_identity(self.anchor, &self.database)?;
                if !same_snapshot(&before, &after) {
                    return Err("SQL v2 database changed after generation validation".into());
                }
                Ok(())
            };
            validate().map_err(|error| io::Error::other(error.to_string()))
        })
    }

    fn revalidate(&self) -> Result<(), Box<dyn Error>> {
        let root = self.anchor.root_path();
        if &capture_sql_v2_first(root)? != self.sources
            || &capture_recordable_git_observation(root)? != self.git
        {
            return Err("SQL v2 inputs changed before replacement".into());
        }
        self.revalidate_local()
    }

    fn revalidate_local(&self) -> Result<(), Box<dyn Error>> {
        let workspace = self.anchor.current_workspace()?;
        if !self
            .config
            .matches(RetainedInput::open(workspace, OsStr::new("config.json"))?)?
            || !self.semantic.still_matches_at(workspace)
        {
            return Err(
                "SQL v2 local configuration or semantic inputs changed before replacement".into(),
            );
        }
        self.baseline.revalidate(self.anchor.root_path())?;
        require_database_identity(self.anchor, &self.database)?;
        Ok(())
    }
}
