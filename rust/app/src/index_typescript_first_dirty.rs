use super::{
    FirstIndexWorkspace, IndexSnapshot, Request, TIMESTAMP, decode_record_rows, layout,
    observe_rows, prepare, tool_version,
};
use crate::anchored_local_read::RetainedInput;
use crate::index_read::{dirty_legacy_typescript_index_health, status_report};
use crate::index_record::{Outcome, index_payload, worktree_co_changes};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
use semctx_cli_args::{FlagValue, ParsedArgs};
use semctx_index_publication::EmptySemanticRead;
use semctx_index_snapshot::read_immutable_checkpointed_index;
use semctx_index_write::{
    IndexGeneration, SCHEMA_VERSION, read_checkpointed_generation_for_replace,
};
use semctx_legacy_ts_observe::observation::{retain_dirty_sources, verified_config};
use semctx_sql_index::PreparedIndex;
use semctx_verification_state_native::{
    PriorBaseline, capture_baseline, capture_dirty_git_observation,
    reconstruct_checked_out_clean_git_state, replace_baseline_if, verification_state_bytes,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::fd::OwnedFd;
use std::path::Path;

type Failure = Box<dyn std::error::Error>;

pub(super) fn run(args: &ParsedArgs<'_>) -> i32 {
    let result = execute(args);
    match result {
        Ok(Output::Index(outcome)) => outcome.write(),
        Ok(Output::Read(report, code)) => {
            println!("{report}");
            code
        }
        Err(error) => {
            eprintln!("semctx: [LEGACY_TYPESCRIPT_DIRTY_PREVIEW_REFUSED] {error}");
            1
        }
    }
}

enum Output {
    Index(Outcome),
    Read(String, i32),
}

fn execute(args: &ParsedArgs<'_>) -> Result<Output, Failure> {
    let record = args.positionals() == ["index"];
    if !args.duplicate_flags().is_empty()
        || !args.flag_bool("json")
        || record != args.flag_bool("record")
        || args.flags().iter().any(|(name, value)| match *name {
            "root" => false,
            "json" | "record" | "legacy-typescript-dirty-preview" => *value != FlagValue::Present,
            _ => true,
        })
    {
        return Err("unsupported dirty TypeScript preview arguments".into());
    }
    let anchor = if args.flags().iter().any(|(name, _)| *name == "root") {
        let root = args
            .flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))
            .ok_or("invalid root")?;
        FirstIndexWorkspace::from_root(Path::new(root))?
    } else {
        FirstIndexWorkspace::from_current_dir()?
    };
    let root = anchor.root_path();
    let command = args.positionals();
    if !matches!(
        command,
        ["index"] | ["status"] | ["index-health"] | ["verify", "diff"]
    ) {
        return Err("unsupported dirty TypeScript preview command".into());
    }
    layout(root, None, true, true)?;
    let semantic = EmptySemanticRead::observe_at(anchor.current_workspace()?)
        .map_err(|error| format!("{error:?}"))?;
    let database = Database::open(&anchor)?;
    let prior = capture_baseline(root)?;
    let git = GitEvidence::capture(root)?;
    let (generation, _) = database.read(&anchor)?;
    let indexed_at = indexed_at(&generation)?;
    let baseline: Value = serde_json::from_slice(prior.bytes())?;
    if baseline["recordedAt"] != indexed_at {
        return Err("expected the original TypeScript index-record checkpoint time".into());
    }
    let retained_config =
        RetainedInput::open(anchor.current_workspace()?, OsStr::new("config.json"))?;
    let config = verified_config(root)?;
    if serde_json::from_slice::<Value>(&retained_config.bytes)? != config {
        return Err(
            "retained TypeScript configuration differs from the admitted configuration".into(),
        );
    }
    if record {
        let historical = reconstruct_checked_out_clean_git_state(root)?;
        git.bind_preimage(&historical)?;
        let before = capture(root, indexed_at, &git, true)?;
        let before_rows = bind_generation(&generation, &before.index)?;
        let old_report =
            semctx_verify_diff::compute_legacy_diff(&[], &before_rows, &config, &[])?.report;
        if state_input(&historical, &old_report, indexed_at)? != prior.bytes() {
            return Err(
                "old canonical v3 does not bind the reconstructed TypeScript HEAD and verdict"
                    .into(),
            );
        }
        let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
        if at.as_str() <= indexed_at {
            return Err("new TypeScript index time must be later than its incumbent".into());
        }
        let after = capture(root, &at, &git, false)?;
        let local = retain_dirty_sources(root, &at, after.source_digest)?;
        let mut rows = after.index.rows.clone();
        rows["metadata"] = serde_json::to_value(&after.index.metadata)?;
        let replacement: IndexSnapshot = serde_json::from_value(rows)?;
        let changes = worktree_co_changes(root, &git.changed, git.head()?)?;
        let verify = |rows: &Value| -> Result<Value, Failure> {
            Ok(
                semctx_verify_diff::compute_legacy_diff(&git.analyzed, rows, &config, &changes)?
                    .report,
            )
        };
        let report = verify(&after.index.rows)?;
        let output = index_payload(&after.index, json!(1))?;
        anchor.replace_existing_if(&generation, &replacement, || {
            let journal = RollbackJournal::capture(&anchor)?;
            if GitEvidence::capture(root)? != git
                || reconstruct_checked_out_clean_git_state(root)? != historical
                || worktree_co_changes(root, &git.changed, git.head()?)? != changes
                || verified_config(root)? != config
            {
                return Err("dirty TypeScript source changed before database publication".into());
            }
            database.revalidate(&anchor)?;
            prior.revalidate(root)?;
            local.revalidate(root)?;
            require_semantic(
                &anchor,
                &semantic,
                "semantic inputs changed before database publication",
            )?;
            require_config(&anchor, &retained_config)?;
            journal.revalidate(&anchor)
        })?;
        let outcome = finish_record(
            &anchor,
            &database,
            &prior,
            &semantic,
            &retained_config,
            &after,
            &git,
            &at,
            &report,
            output,
            || {
                Ok(
                    worktree_co_changes(root, &git.changed, git.head()?)? == changes
                        && verified_config(root)? == config,
                )
            },
            verify,
        )
        .unwrap_or_else(|error| Outcome::Rebuilt(error.to_string()));
        return Ok(Output::Index(outcome));
    }

    let current = capture(root, indexed_at, &git, false)?;
    let rows = bind_generation(&generation, &current.index)?;
    let changes = worktree_co_changes(root, &git.changed, git.head()?)?;
    let report =
        semctx_verify_diff::compute_legacy_diff(&git.analyzed, &rows, &config, &changes)?.report;
    if state_input(&git.state, &report, indexed_at)? != prior.bytes() {
        return Err("dirty v3 does not bind the current TypeScript generation and verdict".into());
    }
    let status = status_report(current.index.seal.clone())?;
    if status["verdict"] != "DIRTY_KNOWN" {
        return Err("current TypeScript generation is not sealed for a dirty working tree".into());
    }
    let output = match command {
        ["status"] => Output::Read(semctx_canonical::canonical_json(&status)?, 0),
        ["index-health"] => {
            let plane: Value = serde_json::from_str(
                current
                    .index
                    .metadata
                    .get("plane_a_index_snapshot_v1")
                    .ok_or("missing Plane A")?,
            )?;
            let health = dirty_legacy_typescript_index_health(&status, &plane)?;
            let code = if health["freshness"]["canRunHighRiskControl"] == true {
                2
            } else {
                3
            };
            Output::Read(serde_json::to_string_pretty(&health)?, code)
        }
        ["verify", "diff"] => {
            let code = if report["verdict"] == "BLOCK" { 3 } else { 0 };
            Output::Read(serde_json::to_string_pretty(&report)?, code)
        }
        _ => return Err("unsupported dirty TypeScript preview command".into()),
    };
    let local = retain_dirty_sources(root, indexed_at, current.source_digest)?;
    let (_, stamp) = final_read(&anchor, &database, &prior, &git, &current, || {
        Ok(
            worktree_co_changes(root, &git.changed, git.head()?)? == changes
                && verified_config(root)? == config,
        )
    })?;
    local.revalidate(root)?;
    require_final_workspace(&anchor, &database, &semantic, &retained_config, stamp)?;
    prior.revalidate(root)?;
    Ok(output)
}

#[allow(clippy::too_many_arguments)]
fn finish_record(
    anchor: &FirstIndexWorkspace,
    database: &Database,
    prior: &PriorBaseline,
    semantic: &EmptySemanticRead,
    retained_config: &RetainedInput,
    current: &Captured,
    git: &GitEvidence,
    at: &str,
    report: &Value,
    mut output: Value,
    stable_history_and_config: impl Fn() -> Result<bool, Failure>,
    verify: impl Fn(&Value) -> Result<Value, Failure>,
) -> Result<Outcome, Failure> {
    let root = anchor.root_path();
    let local = retain_dirty_sources(root, at, current.source_digest)?;
    let (rows, _) = final_read(
        anchor,
        database,
        prior,
        git,
        current,
        &stable_history_and_config,
    )?;
    if verify(&rows)? != *report {
        return Err(
            "persisted TypeScript generation produced a different verification report".into(),
        );
    }
    let input = recording_input(&git.state, report, at);
    replace_baseline_if(root, prior, &input.to_string(), || {
        (|| -> Result<(), Failure> {
            let (stable, stamp) = final_read(
                anchor,
                database,
                prior,
                git,
                current,
                stable_history_and_config,
            )?;
            if stable != rows {
                return Err("persisted TypeScript facts changed during recording".into());
            }
            local.revalidate(root)?;
            require_final_workspace(anchor, database, semantic, retained_config, stamp)
        })()
        .map_err(|error| std::io::Error::other(error.to_string()))
    })?;
    output["verification"] = json!({"recorded":true,"report":report});
    Ok(Outcome::Recorded {
        payload: output,
        destination: root.join(".semctx/verification-state.json"),
        json: true,
    })
}

fn final_read(
    anchor: &FirstIndexWorkspace,
    database: &Database,
    prior: &PriorBaseline,
    git: &GitEvidence,
    current: &Captured,
    stable_history_and_config: impl FnOnce() -> Result<bool, Failure>,
) -> Result<(Value, DatabaseStamp), Failure> {
    let root = anchor.root_path();
    if GitEvidence::capture(root)? != *git || !stable_history_and_config()? {
        return Err("dirty TypeScript inputs changed during verification".into());
    }
    prior.revalidate(root)?;
    let (observed, stamp) = database.read(anchor)?;
    Ok((bind_generation(&observed, &current.index)?, stamp))
}

fn require_semantic(
    anchor: &FirstIndexWorkspace,
    expected: &EmptySemanticRead,
    message: &'static str,
) -> Result<(), Failure> {
    if !expected.still_matches_at(anchor.current_workspace()?) {
        return Err(message.into());
    }
    Ok(())
}

fn require_final_workspace(
    anchor: &FirstIndexWorkspace,
    database: &Database,
    semantic: &EmptySemanticRead,
    retained_config: &RetainedInput,
    stamp: DatabaseStamp,
) -> Result<(), Failure> {
    require_semantic(
        anchor,
        semantic,
        "semantic inputs changed before verification state publication",
    )?;
    require_config(anchor, retained_config)?;
    require_absent_sidecars(
        anchor,
        &["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"],
    )?;
    if database.stamp(anchor)? != stamp {
        return Err("TypeScript database changed after immutable verification readback".into());
    }
    Ok(())
}

fn require_config(anchor: &FirstIndexWorkspace, expected: &RetainedInput) -> Result<(), Failure> {
    let current = RetainedInput::open(anchor.current_workspace()?, OsStr::new("config.json"))?;
    if !expected.matches(current)? {
        return Err("TypeScript configuration inode or bytes changed".into());
    }
    Ok(())
}

fn require_absent_sidecars(anchor: &FirstIndexWorkspace, names: &[&str]) -> Result<(), Failure> {
    let workspace = anchor.current_workspace()?;
    for name in names {
        if !matches!(
            statat(workspace, *name, AtFlags::SYMLINK_NOFOLLOW),
            Err(rustix::io::Errno::NOENT)
        ) {
            return Err("ActiveSidecars".into());
        }
    }
    Ok(())
}

struct RollbackJournal {
    file: OwnedFd,
    stamp: DatabaseStamp,
}

impl RollbackJournal {
    const NAME: &str = "semctx.db-journal";

    fn capture(anchor: &FirstIndexWorkspace) -> Result<Self, Failure> {
        require_absent_sidecars(anchor, &["semctx.db-wal", "semctx.db-shm"])?;
        let file = openat(
            anchor.current_workspace()?,
            Self::NAME,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?;
        let initial = fstat(&file)?;
        if FileType::from_raw_mode(initial.st_mode) != FileType::RegularFile
            || initial.st_nlink != 1
        {
            return Err("expected the ordinary SQLite rollback journal".into());
        }
        let journal = Self {
            file,
            stamp: DatabaseStamp(initial),
        };
        journal.revalidate(anchor)?;
        Ok(journal)
    }

    fn revalidate(&self, anchor: &FirstIndexWorkspace) -> Result<(), Failure> {
        require_absent_sidecars(anchor, &["semctx.db-wal", "semctx.db-shm"])?;
        if self.stamp != DatabaseStamp(fstat(&self.file)?)
            || self.stamp
                != DatabaseStamp(statat(
                    anchor.current_workspace()?,
                    Self::NAME,
                    AtFlags::SYMLINK_NOFOLLOW,
                )?)
        {
            return Err("SQLite rollback journal changed before database publication".into());
        }
        Ok(())
    }
}

fn recording_input(git: &Value, report: &Value, at: &str) -> Value {
    json!({"before":git,"after":git,"analyzedSourceHash":git["analyzedSourceHash"],
      "verdict":report["verdict"],"recordedAt":at})
}

fn state_input(git: &Value, report: &Value, at: &str) -> Result<Vec<u8>, Failure> {
    Ok(verification_state_bytes(
        &recording_input(git, report, at).to_string(),
    )?)
}

struct Database(OwnedFd);

struct DatabaseStamp(rustix::fs::Stat);

impl PartialEq for DatabaseStamp {
    fn eq(&self, other: &Self) -> bool {
        let left = &self.0;
        let right = &other.0;
        left.st_dev == right.st_dev
            && left.st_ino == right.st_ino
            && left.st_mode == right.st_mode
            && left.st_size == right.st_size
            && left.st_mtime == right.st_mtime
            && left.st_mtime_nsec == right.st_mtime_nsec
            && left.st_ctime == right.st_ctime
            && left.st_ctime_nsec == right.st_ctime_nsec
    }
}

impl Database {
    fn open(anchor: &FirstIndexWorkspace) -> Result<Self, Failure> {
        let file = openat(
            anchor.current_workspace()?,
            "semctx.db",
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?;
        if FileType::from_raw_mode(fstat(&file)?.st_mode) != FileType::RegularFile {
            return Err("expected an ordinary checkpointed TypeScript database".into());
        }
        Ok(Self(file))
    }

    fn revalidate(&self, anchor: &FirstIndexWorkspace) -> Result<(), Failure> {
        let db = fstat(&self.0)?;
        let entry = statat(
            anchor.current_workspace()?,
            "semctx.db",
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        if (db.st_dev, db.st_ino) != (entry.st_dev, entry.st_ino) {
            return Err("TypeScript database identity changed".into());
        }
        Ok(())
    }

    fn stamp(&self, anchor: &FirstIndexWorkspace) -> Result<DatabaseStamp, Failure> {
        self.revalidate(anchor)?;
        let version = DatabaseStamp(fstat(&self.0)?);
        if version
            != DatabaseStamp(statat(
                anchor.current_workspace()?,
                "semctx.db",
                AtFlags::SYMLINK_NOFOLLOW,
            )?)
        {
            return Err("TypeScript database changed during version check".into());
        }
        Ok(version)
    }

    fn read(
        &self,
        anchor: &FirstIndexWorkspace,
    ) -> Result<(IndexGeneration, DatabaseStamp), Failure> {
        let stamp = self.stamp(anchor)?;
        let generation = read_immutable_checkpointed_index(
            anchor.root_path(),
            read_checkpointed_generation_for_replace,
        )?;
        if self.stamp(anchor)? != stamp {
            return Err(
                "TypeScript database changed during immutable verification readback".into(),
            );
        }
        Ok((generation, stamp))
    }
}

fn indexed_at(generation: &IndexGeneration) -> Result<&str, Failure> {
    generation
        .metadata()
        .get("indexed_at")
        .map(String::as_str)
        .filter(|value| crate::index_read::canonical_recorded_time(value))
        .ok_or_else(|| "missing canonical incumbent index time".into())
}

fn bind_generation(
    generation: &IndexGeneration,
    prepared: &PreparedIndex,
) -> Result<Value, Failure> {
    let mut metadata: BTreeMap<String, String> = prepared.metadata.clone();
    metadata.extend([
        ("schema_version".into(), SCHEMA_VERSION.into()),
        (
            "node_count".into(),
            prepared.rows["graph"]["nodes"]
                .as_array()
                .ok_or("missing indexed nodes")?
                .len()
                .to_string(),
        ),
        (
            "edge_count".into(),
            prepared.rows["graph"]["edges"]
                .as_array()
                .ok_or("missing indexed edges")?
                .len()
                .to_string(),
        ),
    ]);
    if metadata.len() != 10 || generation.metadata() != &metadata {
        return Err(
            "TypeScript SQLite metadata differ from the independently derived generation".into(),
        );
    }
    let graph = prepared.seal["repositoryGraphHash"]
        .as_str()
        .ok_or("missing TypeScript graph hash")?;
    decode_record_rows(generation.raw_repository_rows()?, graph)
}

struct Captured {
    index: PreparedIndex,
    source_digest: [u8; 32],
}

fn capture(root: &Path, at: &str, git: &GitEvidence, from_head: bool) -> Result<Captured, Failure> {
    let (observed, source_digest) = observe_rows(
        root,
        Request::DirtySnapshotAt {
            timestamp: at,
            from_head,
        },
    )?;
    if !observed["snapshot"]["sidecar"]["discoveryLedger"]
        .as_array()
        .is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry["selectionDecision"] == "selected"
                    && entry["scope"]["language"] == "typescript"
                    && entry["scope"]["selectedPaths"] == json!(git.changed)
            })
        })
    {
        return Err("the modified TypeScript path was not selected by the producer".into());
    }
    let head = git.head()?;
    let clean_status = format!("# branch.oid {head}\0# branch.head (detached)\0");
    let (status, patch) = if from_head {
        (clean_status.as_bytes(), b"".as_slice())
    } else {
        (git.status.as_slice(), git.full.as_slice())
    };
    let version = tool_version().ok_or("missing TypeScript tool version")?;
    let index = prepare(root, &observed, at, &version, head, status, patch)?;
    Ok(Captured {
        index,
        source_digest,
    })
}

fn patch_blob_coordinates(patch: &[u8]) -> Result<(&str, &str), Failure> {
    let line = std::str::from_utf8(patch)?
        .lines()
        .nth(1)
        .and_then(|line| line.strip_prefix("index "))
        .and_then(|line| line.strip_suffix(" 100644"))
        .ok_or("missing ordinary TypeScript patch blob coordinates")?;
    let (old, new) = line
        .split_once("..")
        .ok_or("invalid TypeScript patch blob coordinates")?;
    if [old, new].into_iter().any(|oid| {
        !(4..=64).contains(&oid.len())
            || !oid
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }) {
        return Err("invalid TypeScript patch object ID".into());
    }
    Ok((old, new))
}

#[derive(PartialEq, Eq)]
struct GitEvidence {
    state: Value,
    analyzed: Vec<u8>,
    full: Vec<u8>,
    status: Vec<u8>,
    changed: Vec<String>,
}

impl GitEvidence {
    fn capture(root: &Path) -> Result<Self, Failure> {
        let (state, analyzed) = capture_dirty_git_observation(root)?;
        let changed = semctx_verify_diff::legacy_changed_files(&analyzed)?;
        if changed.len() != 1 {
            return Err("expected one modified TypeScript source path".into());
        }
        let git = |args: &[&str]| -> Result<Vec<u8>, Failure> {
            let output = semctx_git_observation::git_object_output(root, args, 1024 * 1024)?;
            if !output.status.success() || !output.stderr.is_empty() {
                return Err("dirty TypeScript Git capture failed".into());
            }
            Ok(output.stdout)
        };
        let status = git(&[
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--",
            ".",
        ])?;
        let full = git(&[
            "-c",
            "diff.autoRefreshIndex=false",
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "HEAD",
            "--",
            ".",
        ])?;
        if semctx_verify_diff::legacy_changed_files(&full)? != changed {
            return Err("Git patch and analyzed TypeScript scope differ".into());
        }
        let (old, new) = patch_blob_coordinates(&full)?;
        let (analyzed_old, analyzed_new) = patch_blob_coordinates(&analyzed)?;
        if !old.starts_with(analyzed_old) || !new.starts_with(analyzed_new) {
            return Err("Git patch and analyzed TypeScript blob coordinates differ".into());
        }
        Ok(Self {
            state,
            analyzed,
            full,
            status,
            changed,
        })
    }

    fn head(&self) -> Result<&str, Failure> {
        self.state["headCommit"]
            .as_str()
            .ok_or_else(|| "missing verified TypeScript HEAD".into())
    }

    fn bind_preimage(&self, historical: &Value) -> Result<(), Failure> {
        if historical["headCommit"] != self.head()?
            || historical["indexStateHash"] != self.state["indexStateHash"]
            || historical["headTreeHash"] != self.state["headTreeHash"]
            || historical["repositoryStateHash"] == self.state["repositoryStateHash"]
            || historical["contentStateHash"] == self.state["contentStateHash"]
        {
            return Err(
                "dirty TypeScript source does not bind the reconstructed clean HEAD".into(),
            );
        }
        Ok(())
    }
}
