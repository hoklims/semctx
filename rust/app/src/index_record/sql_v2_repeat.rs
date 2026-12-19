use crate::anchored_local_read::{RetainedInput, same_snapshot};
use crate::verify_clean::sql_v2::TrackedEditInputs;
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
use super::types::{Outcome, STATE_PATH, index_payload, index_snapshot, recorded_outcome};
use crate::index_v2_shared::{recording_input, validate_sql_v2_generation};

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

enum Sources<'a> {
    Clean {
        git: &'a (Value, Vec<u8>),
        capture: &'a Value,
        config: RetainedInput,
        semantic: EmptySemanticRead,
    },
    Unstaged(&'a TrackedEditInputs),
}

pub(super) struct Repeat<'a> {
    anchor: &'a FirstIndexWorkspace,
    baseline: &'a PriorBaseline,
    generation: IndexGeneration,
    database: OwnedFd,
    sources: Sources<'a>,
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
        let workspace = anchor.current_workspace()?;
        let config = RetainedInput::open(workspace, OsStr::new("config.json"))?;
        let semantic = EmptySemanticRead::observe_at(workspace)
            .map_err(|_| "unsupported SQL v2 semantic inputs")?;
        let database = open_database(anchor)?;
        let generation = read_generation(anchor, &database)?;
        let timestamp = generation
            .metadata()
            .get("indexed_at")
            .filter(|time| crate::index_v2_shared::canonical_recorded_time(time))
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
            sources: Sources::Clean {
                git,
                capture: sources,
                config,
                semantic,
            },
            prepared,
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
        self.replace_baseline_checked(input, || Ok(()), after_generation)
    }

    fn replace_baseline_checked(
        &self,
        input: &str,
        before_revalidation: impl FnOnce() -> Result<(), Box<dyn Error>>,
        after_generation: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> io::Result<()> {
        replace_baseline_if(self.anchor.root_path(), self.baseline, input, || {
            let validate = || -> Result<(), Box<dyn Error>> {
                before_revalidation()?;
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
        match &self.sources {
            Sources::Clean { git, capture, .. } => {
                if &capture_sql_v2_first(root)? != *capture
                    || &capture_recordable_git_observation(root)? != *git
                {
                    return Err("SQL v2 inputs changed before replacement".into());
                }
            }
            Sources::Unstaged(inputs) => inputs.require_git_current(root)?,
        }
        self.revalidate_local()
    }

    fn revalidate_local(&self) -> Result<(), Box<dyn Error>> {
        match &self.sources {
            Sources::Clean {
                config, semantic, ..
            } => {
                let workspace = self.anchor.current_workspace()?;
                if !config.matches(RetainedInput::open(workspace, OsStr::new("config.json"))?)?
                    || !semantic.still_matches_at(workspace)
                {
                    return Err(
                        "SQL v2 local configuration or semantic inputs changed before replacement"
                            .into(),
                    );
                }
            }
            Sources::Unstaged(inputs) => inputs.require_local_current(self.anchor)?,
        }
        self.baseline.revalidate(self.anchor.root_path())?;
        require_database_identity(self.anchor, &self.database)?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum DirtyRecordStage {
    Sqlite,
    Baseline,
}

struct DirtyRecordOutput {
    workers: Value,
    json: bool,
}

pub(super) fn record_dirty(
    anchor: &FirstIndexWorkspace,
    baseline: &PriorBaseline,
    observed: &(Value, Vec<u8>),
    at: &str,
    version: &str,
    workers: Value,
    json: bool,
) -> Result<Outcome, Box<dyn Error>> {
    record_dirty_with(
        anchor,
        baseline,
        observed,
        at,
        version,
        DirtyRecordOutput { workers, json },
        |_| Ok(()),
    )
}

fn record_dirty_with(
    anchor: &FirstIndexWorkspace,
    baseline: &PriorBaseline,
    observed: &(Value, Vec<u8>),
    at: &str,
    version: &str,
    output: DirtyRecordOutput,
    after_stage: impl Fn(DirtyRecordStage) -> Result<(), Box<dyn Error>>,
) -> Result<Outcome, Box<dyn Error>> {
    let root = anchor.root_path();
    let inputs = TrackedEditInputs::capture(anchor)?;
    if inputs.current_git() != observed {
        return Err("SQL v2 snapshot changed during capture".into());
    }
    let database = open_database(anchor)?;
    let generation = read_generation(anchor, &database)?;
    inputs.authenticate_prior(
        root,
        baseline,
        generation.metadata(),
        generation.raw_repository_rows()?,
        version,
    )?;
    let prepared = inputs.prepare_current(root, at, version)?;
    let changes = inputs.co_changes(root)?;
    let expected_report = inputs.rebuilt_report(&prepared.rows, &changes)?;
    if expected_report["verdict"] != "WARN" {
        return Err("unsupported SQL v2 rebuild report".into());
    }
    let payload = index_payload(&prepared, output.workers)?;
    let repeat = Repeat {
        anchor,
        baseline,
        generation,
        database,
        sources: Sources::Unstaged(&inputs),
        prepared: &prepared,
    };
    repeat.revalidate()?;
    let check_co_changes = || -> Result<(), Box<dyn Error>> {
        if inputs.co_changes(root)? != changes {
            return Err("SQL v2 co-change history changed before replacement".into());
        }
        Ok(())
    };
    repeat.replace_index_with(&index_snapshot(&prepared)?, || {
        check_co_changes()?;
        after_stage(DirtyRecordStage::Sqlite)
    })?;
    let verification = || -> Result<Value, Box<dyn Error>> {
        let generation = read_generation(anchor, &repeat.database)?;
        let rows = validate_sql_v2_generation(
            generation.metadata(),
            generation.raw_repository_rows()?,
            &prepared,
        )?;
        let report = inputs.rebuilt_report(&rows, &changes)?;
        if report != expected_report {
            return Err("rebuilt SQL v2 verification report changed".into());
        }
        let input = recording_input(&observed.0, &observed.0, &observed.0, &report, at);
        repeat.replace_baseline_checked(&input, check_co_changes, || {
            after_stage(DirtyRecordStage::Baseline)
        })?;
        Ok(report)
    };
    Ok(recorded_outcome(
        verification(),
        payload,
        root.join(STATE_PATH),
        output.json,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, fs, process::Command};

    #[test]
    fn dirty_replacement_refuses_late_input_drift_before_each_effect() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(root.join("migrations")).unwrap();
        let migration = root.join("migrations/schema.sql");
        let second_sql = root.join("migrations/other.sql");
        fs::write(
            &migration,
            "CREATE TABLE account (id integer);
",
        )
        .unwrap();
        fs::write(
            &second_sql,
            "CREATE TABLE item (id integer);
",
        )
        .unwrap();
        for args in [
            &["init", "--template=", "-q"][..],
            &["config", "core.autocrlf", "false"],
            &[
                "add",
                "-f",
                "--",
                "migrations/schema.sql",
                "migrations/other.sql",
            ],
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-qm",
                "schema",
            ],
        ] {
            let result = Command::new("git")
                .current_dir(root)
                .args([
                    "-c",
                    "maintenance.auto=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
        fs::create_dir(root.join(".git/info")).unwrap();
        fs::create_dir(root.join(".git/hooks")).unwrap();
        fs::write(
            root.join(".git/info/exclude"),
            "/.semctx/
",
        )
        .unwrap();
        let mut policy: Value = serde_json::from_str(include_str!(
            "../../../../packages/core/src/config-defaults-v1.json"
        ))
        .unwrap();
        policy["version"] = serde_json::json!(2);
        policy["selectionMode"] = serde_json::json!("globs-v1");
        policy["include"] = serde_json::json!(["migrations/**/*.sql"]);
        policy["docsDirs"] = serde_json::json!([]);
        policy["languages"] =
            serde_json::json!({"typescript":"off","python":"off","markdown":"off","sql":"on"});
        let configuration = workspace.join("config.json");
        fs::write(&configuration, policy.to_string()).unwrap();
        let args = [
            "index",
            "--record",
            "--json",
            "--root",
            root.to_str().unwrap(),
            "--sql-v2-first-record-preview",
        ]
        .map(OsString::from);
        assert!(matches!(
            crate::index_record::run(&args),
            Some(Outcome::Recorded { .. })
        ));
        let db_path = workspace.join("semctx.db");
        let state_path = root.join(STATE_PATH);
        let old_db = fs::read(&db_path).unwrap();
        let old_state = fs::read(&state_path).unwrap();
        fs::write(
            &migration,
            "CREATE TABLE account (id bigint);
",
        )
        .unwrap();
        let anchor = FirstIndexWorkspace::from_root(root).unwrap();
        let baseline = semctx_verification_state_native::capture_baseline(root).unwrap();
        let git = capture_recordable_git_observation(root).unwrap();
        let at = time::OffsetDateTime::now_utc()
            .format(crate::index_record::types::ISO_MILLISECONDS)
            .unwrap();
        let version = crate::index_v2_shared::tool_version().unwrap();

        let refused = record_dirty_with(
            &anchor,
            &baseline,
            &git,
            &at,
            &version,
            DirtyRecordOutput {
                workers: serde_json::json!(1),
                json: true,
            },
            |stage| {
                assert!(matches!(stage, DirtyRecordStage::Sqlite));
                assert!(workspace.join("semctx.db-journal").is_file());
                fs::write(&configuration, format!("{policy} "))?;
                Ok(())
            },
        );
        assert!(
            refused
                .err()
                .unwrap()
                .to_string()
                .contains("verification source changed")
        );
        assert_eq!(fs::read(&db_path).unwrap(), old_db);
        assert_eq!(fs::read(&state_path).unwrap(), old_state);
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
        fs::write(&configuration, policy.to_string()).unwrap();

        let partial = record_dirty_with(
            &anchor,
            &baseline,
            &git,
            &at,
            &version,
            DirtyRecordOutput {
                workers: serde_json::json!(1),
                json: true,
            },
            |stage| {
                if matches!(stage, DirtyRecordStage::Baseline) {
                    assert!(
                        fs::read_dir(&workspace)?.any(|entry| entry.is_ok_and(|entry| entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".verification-state-")))
                    );
                    fs::write(
                        &second_sql,
                        "CREATE TABLE item (id bigint);
",
                    )?;
                }
                Ok(())
            },
        )
        .unwrap();
        let Outcome::Rebuilt(error) = partial else {
            panic!("expected rebuilt SQLite without v3 publication")
        };
        assert!(error.contains("tracked local inputs changed"), "{error}");
        assert_ne!(fs::read(&db_path).unwrap(), old_db);
        assert_eq!(fs::read(&state_path).unwrap(), old_state);
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
    }
}
