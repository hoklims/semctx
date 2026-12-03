use super::{
    Outcome, PreparedIndex, STATE_PATH, capture_recordable_git_observation, deprecated_repeat,
    index_snapshot, recorded_outcome, verify_rebuilt_index,
};
use crate::anchored_local_read::{
    RetainedInput, open_nofollow_directory_chain, same_node, same_snapshot,
};
use rustix::fs::{AtFlags, FileType, fstat, statat};
use rustix::io::Errno;
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use semctx_git_observation::{git_object_output, read_local_git_blob};
use semctx_index_publication::EmptySemanticRead;
use semctx_index_snapshot::read_immutable_staged_index;
use semctx_index_write::{
    FirstIndexWorkspace, IndexSnapshot, read_checkpointed_generation_for_replace,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::error::Error;
use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

type Failure = Box<dyn Error>;

fn paths(capture: &Value) -> Option<[&str; 2]> {
    let [first, second] = capture["files"].as_array()?.as_slice() else {
        return None;
    };
    let names = [first["relPath"].as_str()?, second["relPath"].as_str()?];
    (names[0] != names[1]
        && names.iter().all(|path| {
            path.strip_suffix(".md").is_some_and(|stem| {
                !stem.is_empty()
                    && stem
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
        }))
    .then_some(names)
}

fn unique_ids(rows: &[Value]) -> bool {
    let mut ids = BTreeSet::new();
    rows.iter()
        .all(|row| row["id"].as_str().is_some_and(|id| ids.insert(id)))
}

pub(super) fn matches(capture: &Value, prepared: &PreparedIndex) -> bool {
    let Some(paths) = paths(capture) else {
        return false;
    };
    let rows = &prepared.rows;
    let (Some(nodes), Some(edges), Some(evidence), Some(claims)) = (
        rows["graph"]["nodes"].as_array(),
        rows["graph"]["edges"].as_array(),
        rows["evidence"].as_array(),
        rows["claims"].as_array(),
    ) else {
        return false;
    };
    let mut repositories = nodes.iter().filter(|node| node["kind"] == "repository");
    let Some(repository) = repositories.next() else {
        return false;
    };
    if repositories.next().is_some()
        || nodes.len() != 5
        || edges.len() != 4
        || claims.len() != 2
        || evidence.len() != 2
        || [nodes, edges, evidence, claims]
            .into_iter()
            .any(|rows| !unique_ids(rows))
        || rows["unresolvedReferences"] != json!([])
    {
        return false;
    }
    paths.into_iter().all(|path| {
        let find_node = |kind: &str| {
            nodes
                .iter()
                .find(|node| node["kind"] == kind && node["filePath"] == path)
        };
        let (Some(document), Some(decision)) = (find_node("document"), find_node("decision"))
        else {
            return false;
        };
        let source = json!({"filePath": path, "startLine": 1, "sourceKind": "document"});
        let sources = json!([source]);
        let Some(reference) = evidence.iter().find(|reference| {
            reference["filePath"] == path
                && reference["startLine"] == 1
                && reference["sourceKind"] == "document"
                && reference["id"].is_string()
        }) else {
            return false;
        };
        let statement = &decision["metadata"]["statement"];
        let has_edge = |kind: &str, from: &Value, to: &Value| {
            edges.iter().any(|edge| {
                edge["kind"] == kind
                    && &edge["from"] == from
                    && &edge["to"] == to
                    && edge["evidence"] == sources
            })
        };
        statement.as_str().is_some_and(|text| !text.is_empty())
            && document["evidence"] == sources
            && decision["evidence"] == sources
            && document["metadata"]["type"] == "adr"
            && has_edge("belongs_to", &document["id"], &repository["id"])
            && has_edge("decides", &document["id"], &decision["id"])
            && claims.iter().any(|claim| {
                claim["kind"] == "decision"
                    && claim["verificationStatus"] == "documented"
                    && &claim["statement"] == statement
                    && claim["subjectNodeIds"] == json!([decision["id"]])
                    && claim["evidenceIds"] == json!([reference["id"]])
            })
    })
}

struct Inputs {
    config: RetainedInput,
    documents: [RetainedInput; 2],
    semantic: EmptySemanticRead,
}

impl Inputs {
    fn open(anchor: &FirstIndexWorkspace, paths: [&str; 2]) -> Result<Self, Failure> {
        let workspace = anchor.current_workspace()?;
        let root = open_nofollow_directory_chain(anchor.root_path())?;
        let root = root.last().ok_or("missing Markdown repository anchor")?;
        let config = RetainedInput::open(workspace, OsStr::new("config.json"))?;
        let documents = [
            RetainedInput::open(root.as_fd(), OsStr::new(paths[0]))?,
            RetainedInput::open(root.as_fd(), OsStr::new(paths[1]))?,
        ];
        let semantic = EmptySemanticRead::observe_at(workspace)
            .map_err(|_| "unsupported Markdown semantic inputs")?;
        anchor.current_workspace()?;
        Ok(Self {
            config,
            documents,
            semantic,
        })
    }

    fn bind(
        &self,
        root: &Path,
        paths: [&str; 2],
        capture: &Value,
        head: &str,
    ) -> Result<(), Failure> {
        let ConfigProjection::Parsed(projected) =
            project_config(std::str::from_utf8(&self.config.bytes)?)
        else {
            return Err("unsupported Markdown policy".into());
        };
        if projected.version() != ConfigVersion::V1 {
            return Err("unsupported Markdown policy version".into());
        }
        let mut policy = projected.into_json();
        policy["repositoryRoot"] = json!(root.to_str().ok_or("invalid Markdown repository path")?);
        if policy != capture["config"] {
            return Err("Markdown policy differs from the analyzed configuration".into());
        }
        let files = capture["files"]
            .as_array()
            .ok_or("missing analyzed Markdown sources")?;
        for ((path, document), file) in paths.into_iter().zip(&self.documents).zip(files) {
            if file["content"].as_str().map(str::as_bytes) != Some(document.bytes.as_slice()) {
                return Err("Markdown source differs from the analyzed document".into());
            }
            let tree = git_object_output(root, &["ls-tree", "-z", head, "--", path], 1024)?;
            let entry = std::str::from_utf8(&tree.stdout)?;
            let (fields, name) = entry
                .strip_suffix('\0')
                .and_then(|entry| entry.split_once('\t'))
                .ok_or("missing committed Markdown source")?;
            let oid = fields
                .strip_prefix("100644 blob ")
                .ok_or("expected an ordinary committed Markdown source")?;
            if !tree.status.success()
                || !tree.stderr.is_empty()
                || path != name
                || !matches!(oid.len(), 40 | 64)
                || !oid.bytes().all(|byte| byte.is_ascii_hexdigit())
                || read_local_git_blob(root, oid, 1024 * 1024 + 1)? != document.bytes
            {
                return Err("Markdown source differs from its committed document".into());
            }
        }
        Ok(())
    }

    fn require_current(
        &self,
        anchor: &FirstIndexWorkspace,
        paths: [&str; 2],
    ) -> Result<(), Failure> {
        let current = Self::open(anchor, paths)?;
        let [first, second] = current.documents;
        if !self.config.matches(current.config)?
            || !self.documents[0].matches(first)?
            || !self.documents[1].matches(second)?
            || !self.semantic.still_matches_at(anchor.current_workspace()?)
        {
            return Err("retained Markdown inputs changed before publication".into());
        }
        Ok(())
    }
}

fn require_absent_state(anchor: &FirstIndexWorkspace) -> Result<(), Failure> {
    match statat(
        anchor.current_workspace()?,
        "verification-state.json",
        AtFlags::SYMLINK_NOFOLLOW,
    ) {
        Err(Errno::NOENT) => Ok(()),
        result => Err(io::Error::other(format!(
            "verification state is no longer absent: {result:?}"
        ))
        .into()),
    }
}

pub(super) enum DatabaseTarget {
    Absent,
    Incumbent,
}

enum PublishedDatabase {
    Placed(RetainedInput),
    Rebuilt(OwnedFd),
}

fn replace_authenticated_database(
    anchor: &FirstIndexWorkspace,
    sources: &Value,
    prepared: &PreparedIndex,
    snapshot: &IndexSnapshot,
    fence: impl Fn() -> Result<(), Failure>,
) -> Result<OwnedFd, Failure> {
    let name = OsStr::new("semctx.db");
    deprecated_repeat::require_sidecars_absent(anchor, deprecated_repeat::Sidecars::All)?;
    let incumbent = RetainedInput::open(anchor.current_workspace()?, name)?;
    let database = incumbent.opened_file().as_fd().try_clone_to_owned()?;
    let generation = deprecated_repeat::read_generation(anchor, &database)?;
    let indexed_at = generation
        .metadata()
        .get("indexed_at")
        .filter(|time| crate::index_read::canonical_recorded_time(time))
        .ok_or("invalid existing Markdown index timestamp")?;
    let version = prepared.seal["toolVersion"]
        .as_str()
        .ok_or("missing Markdown tool version")?;
    let prior = semctx_sql_index::prepare_clean_markdown_relations(
        anchor.root_path(),
        sources,
        indexed_at,
        version,
    )?;
    deprecated_repeat::check_generation(&generation, &prior).map_err(|error| {
        io::Error::other(format!(
            "prior Markdown generation does not match the repository: {error}"
        ))
    })?;
    fence()?;
    deprecated_repeat::require_sidecars_absent(anchor, deprecated_repeat::Sidecars::All)?;
    if !incumbent.matches(RetainedInput::open(anchor.current_workspace()?, name)?)? {
        return Err("existing Markdown SQLite changed before replacement".into());
    }
    anchor.replace_existing_if(&generation, snapshot, || {
        let journal_name = "semctx.db-journal";
        let journal = statat(
            anchor.current_workspace()?,
            journal_name,
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        if FileType::from_raw_mode(journal.st_mode) != FileType::RegularFile {
            return Err("expected ordinary Markdown rollback journal during replacement".into());
        }
        fence()?;
        let current = statat(
            anchor.current_workspace()?,
            journal_name,
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        if !same_snapshot(&journal, &current) {
            return Err("Markdown rollback journal changed during replacement".into());
        }
        let current = deprecated_repeat::require_database_identity(anchor, &database)?;
        if current.st_nlink != 1 {
            return Err("Markdown SQLite gained another link during replacement".into());
        }
        deprecated_repeat::require_sidecars_absent(anchor, deprecated_repeat::Sidecars::Wal)?;
        Ok(())
    })?;
    Ok(database)
}

fn publish_first_database(
    anchor: &FirstIndexWorkspace,
    prepared: &PreparedIndex,
    snapshot: &IndexSnapshot,
    database_name: &OsStr,
    fence: impl Fn() -> Result<(), Failure>,
    check_inputs: impl Fn() -> Result<(), Failure>,
) -> Result<RetainedInput, Failure> {
    let mut database = None;
    anchor.publish_first_if(snapshot, |staging| {
        fence()?;
        deprecated_repeat::require_sidecars_absent(anchor, deprecated_repeat::Sidecars::All)?;
        let chain = open_nofollow_directory_chain(staging)?;
        let directory = chain
            .last()
            .ok_or("missing anchored Markdown index stage")?;
        let staged = RetainedInput::open(directory.as_fd(), database_name)?;
        let generation = read_immutable_staged_index(
            staging,
            staged.opened_file(),
            |connection| {
                let extras: bool = connection.query_row(
                    "SELECT EXISTS(SELECT 1 FROM task_frames) OR EXISTS(SELECT 1 FROM context_packs)",
                    [],
                    |row| row.get(0),
                )?;
                if extras {
                    return Err("staged Markdown SQLite contains unexpected workspace rows".into());
                }
                read_checkpointed_generation_for_replace(connection)
            },
        )?;
        deprecated_repeat::check_generation(&generation, prepared)?;
        check_inputs()?;
        require_absent_state(anchor)?;
        deprecated_repeat::require_sidecars_absent(anchor, deprecated_repeat::Sidecars::All)?;
        if !staged.matches(RetainedInput::open(directory.as_fd(), database_name)?)? {
            return Err("staged Markdown SQLite changed before publication".into());
        }
        database = Some(staged);
        Ok(())
    })?;
    database.ok_or_else(|| "missing retained Markdown SQLite generation".into())
}

pub(super) fn record(
    anchor: &FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    sources: &Value,
    prepared: &PreparedIndex,
    payload: Value,
    json: bool,
    target: DatabaseTarget,
) -> Result<Outcome, Failure> {
    let root = anchor.root_path();
    let destination = root.join(STATE_PATH);
    let paths = paths(sources).ok_or("missing Markdown decision paths")?;
    let inputs = Inputs::open(anchor, paths)?;
    let head = before.0["headCommit"]
        .as_str()
        .ok_or("missing Markdown Git HEAD")?;
    inputs.bind(root, paths, sources, head)?;
    let fence = || -> Result<(), Failure> {
        if &capture_recordable_git_observation(root)? != before
            || &semctx_sql_index::capture(root)? != sources
        {
            return Err("Markdown decision inputs changed during verification".into());
        }
        require_absent_state(anchor)?;
        inputs.require_current(anchor, paths)
    };
    let snapshot = index_snapshot(prepared)?;
    let database_name = OsStr::new("semctx.db");
    let published = match target {
        DatabaseTarget::Absent => PublishedDatabase::Placed(publish_first_database(
            anchor,
            prepared,
            &snapshot,
            database_name,
            &fence,
            || inputs.require_current(anchor, paths),
        )?),
        DatabaseTarget::Incumbent => {
            match replace_authenticated_database(anchor, sources, prepared, &snapshot, &fence) {
                Ok(database) => PublishedDatabase::Rebuilt(database),
                Err(error) => return Ok(Outcome::MarkdownIncumbentRefused(error.to_string())),
            }
        }
    };
    let verification = || -> Result<Value, Failure> {
        let database = match published {
            PublishedDatabase::Placed(database) => database,
            PublishedDatabase::Rebuilt(original) => {
                let current = RetainedInput::open(anchor.current_workspace()?, database_name)?;
                if !same_node(&fstat(&original)?, &fstat(current.opened_file())?) {
                    return Err("Markdown SQLite changed identity during replacement".into());
                }
                current
            }
        };
        let current_database = || -> Result<(), Failure> {
            if !database.matches(RetainedInput::open(
                anchor.current_workspace()?,
                database_name,
            )?)? {
                return Err("Markdown SQLite changed before verification state publication".into());
            }
            deprecated_repeat::require_sidecars_absent(anchor, deprecated_repeat::Sidecars::All)?;
            Ok(())
        };
        current_database()?;
        verify_rebuilt_index(
            root,
            semctx_sql_index::capture,
            prepared,
            before,
            sources,
            &super::Baseline::Absent,
            |input| {
                let recording: Value = serde_json::from_str(input).map_err(io::Error::other)?;
                if recording["verdict"] != "PASS" {
                    return Err(io::Error::other(
                        "clean Markdown decisions did not pass verification",
                    ));
                }
                semctx_verification_state_native::publish_first_in_workspace_if(
                    anchor.current_workspace()?,
                    input,
                    || {
                        let validate = || -> Result<(), Failure> {
                            fence()?;
                            current_database()?;
                            deprecated_repeat::check_complete_generation(root, prepared)?;
                            inputs.require_current(anchor, paths)?;
                            current_database()
                        };
                        validate().map_err(|error| io::Error::other(error.to_string()))
                    },
                )
            },
        )
    };
    Ok(recorded_outcome(verification(), payload, destination, json))
}
