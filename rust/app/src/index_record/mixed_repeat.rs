use super::{
    Captured, Failure, FirstIndexWorkspace, OsStr, PreparedIndex, RetainedInput, Value,
    capture_clean_git_state, prepare_bound, read_generation, text, verify_generation,
};
use crate::anchored_local_read::same_snapshot;
use crate::index_record::deprecated_repeat::{
    Sidecars, open_database, read_generation as read_database_generation,
    require_database_identity, require_sidecars_absent,
};
use crate::index_record::types::{
    APP_SERVICES, ISO_MILLISECONDS, Outcome, STATE_PATH, index_payload, index_snapshot,
    recorded_outcome,
};
use crate::index_v2_shared::{recording_input, require_sql_journals_absent};
use rustix::fs::{AtFlags, FileType, statat};
use semctx_index_write::{IndexGeneration, IndexSnapshot};
use semctx_verification_state_native::{
    PriorBaseline, capture_baseline, replace_baseline_if, verification_state_bytes,
};
use serde_json::json;
use std::io;
use std::os::fd::OwnedFd;

pub(super) fn record(anchor: &FirstIndexWorkspace, as_json: bool) -> Result<Outcome, Failure> {
    let repeat = Repeat::capture(anchor)?;
    let payload = index_payload(&repeat.prepared, json!(1))?;
    repeat.replace_index(&index_snapshot(&repeat.prepared)?, || Ok(()))?;
    let verification = repeat.publish(|| Ok(()));
    Ok(recorded_outcome(
        verification,
        payload,
        anchor.root_path().join(STATE_PATH),
        as_json,
    ))
}

struct Repeat<'a> {
    anchor: &'a FirstIndexWorkspace,
    captured: Captured,
    config: Value,
    git: Value,
    baseline: PriorBaseline,
    database: OwnedFd,
    generation: IndexGeneration,
    prepared: PreparedIndex,
}

impl<'a> Repeat<'a> {
    fn capture(anchor: &'a FirstIndexWorkspace) -> Result<Self, Failure> {
        let root = anchor.root_path();
        require_sql_journals_absent(root)?;
        let captured = Captured::open_profile(anchor, super::Companion::read_config(anchor)?)?;
        let config = captured.project_config(root)?;
        let git = capture_clean_git_state(root)?;
        captured.bind_sources(anchor, &git)?;
        let baseline = capture_baseline(root)?;
        let database = open_database(anchor)?;
        let before = require_database_identity(anchor, &database)?;
        let retained = RetainedInput::open(anchor.current_workspace()?, OsStr::new("semctx.db"))?;
        let generation = read_database_generation(anchor, &database)?;
        let previous_at = generation
            .metadata()
            .get("indexed_at")
            .filter(|text| crate::index_v2_shared::canonical_recorded_time(text))
            .ok_or("unsupported mixed index timestamp")?;
        let app: Value = serde_json::from_str(APP_SERVICES)?;
        let version = format!("{}@{}", text(&app, "name")?, text(&app, "version")?);
        let previous = prepare_bound(root, &captured, &config, &git, previous_at, &version)?;
        let rows = verify_generation(
            (
                generation.metadata().clone(),
                generation.raw_repository_rows()?,
            ),
            &previous,
        )?;
        let report = clean_report(&rows, &config)?;
        if verification_state_bytes(&recording_input(&git, &git, &git, &report, previous_at))?
            != baseline.bytes()
        {
            return Err("unsupported mixed verification baseline".into());
        }
        let at = time::OffsetDateTime::now_utc().format(ISO_MILLISECONDS)?;
        let prepared = prepare_bound(root, &captured, &config, &git, &at, &version)?;
        let repeat = Self {
            anchor,
            captured,
            config,
            git,
            baseline,
            database,
            generation,
            prepared,
        };
        repeat.revalidate()?;
        if !retained.matches(RetainedInput::open(
            anchor.current_workspace()?,
            OsStr::new("semctx.db"),
        )?)? || !same_snapshot(
            &before,
            &require_database_identity(anchor, &repeat.database)?,
        ) {
            return Err("mixed index changed before replacement".into());
        }
        Ok(repeat)
    }

    fn replace_index(
        &self,
        snapshot: &IndexSnapshot,
        after_stage: impl FnOnce() -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let root = self.anchor.root_path();
        require_sql_journals_absent(root)?;
        self.anchor
            .replace_existing_if(&self.generation, snapshot, || {
                let workspace = self.anchor.current_workspace()?;
                let journal = statat(workspace, "semctx.db-journal", AtFlags::SYMLINK_NOFOLLOW)?;
                if FileType::from_raw_mode(journal.st_mode) != FileType::RegularFile {
                    return Err("expected ordinary mixed rollback journal".into());
                }
                after_stage()?;
                self.revalidate()?;
                require_sidecars_absent(self.anchor, Sidecars::Wal)?;
                let workspace = self.anchor.current_workspace()?;
                let current = statat(workspace, "semctx.db-journal", AtFlags::SYMLINK_NOFOLLOW)?;
                if !same_snapshot(&journal, &current) {
                    return Err("mixed rollback journal changed during replacement".into());
                }
                Ok(())
            })
    }

    fn publish(
        &self,
        after_generation: impl FnOnce() -> Result<(), Failure>,
    ) -> Result<Value, Failure> {
        let root = self.anchor.root_path();
        let name = OsStr::new("semctx.db");
        let retained = RetainedInput::open(self.anchor.current_workspace()?, name)?;
        let rows = verify_generation(read_generation(self.anchor, &retained)?, &self.prepared)?;
        let report = clean_report(&rows, &self.config)?;
        let at = &self.prepared.metadata["indexed_at"];
        let input = recording_input(&self.git, &self.git, &self.git, &report, at);
        replace_baseline_if(root, &self.baseline, &input, || {
            let validate = || -> Result<(), Failure> {
                self.revalidate()?;
                verify_generation(read_generation(self.anchor, &retained)?, &self.prepared)?;
                after_generation()?;
                self.captured.require_current(self.anchor)?;
                let current = RetainedInput::open(self.anchor.current_workspace()?, name)?;
                if !retained.matches(current)? {
                    return Err("mixed database changed after generation observation".into());
                }
                require_database_identity(self.anchor, &self.database)?;
                require_sql_journals_absent(root)?;
                Ok(())
            };
            validate().map_err(|error| io::Error::other(error.to_string()))
        })?;
        Ok(report)
    }

    fn revalidate(&self) -> Result<(), Failure> {
        let root = self.anchor.root_path();
        if capture_clean_git_state(root)? != self.git {
            return Err("mixed Git inputs changed during replacement".into());
        }
        self.captured.require_current(self.anchor)?;
        self.baseline.revalidate(root)?;
        require_database_identity(self.anchor, &self.database)?;
        Ok(())
    }
}

fn clean_report(rows: &Value, config: &Value) -> Result<Value, Failure> {
    let report = semctx_verify_diff::compute_globs_v2_clean_diff(&[], rows, config)?;
    if report["verdict"] != "PASS" {
        return Err("mixed clean verification did not pass".into());
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_record::{
        mixed::{Companion, record_first},
        types::DATABASE_PATH,
    };
    use semctx_index_write::{capture_index_generation, replace_index_generation};
    use std::{fs, path::Path, process::Command};

    #[test]
    fn mixed_repeat_refuses_late_config_semantic_and_database_drift() {
        let temp = tempfile::tempdir().unwrap();
        let repository = temp.path().join("mixed");
        let root = repository.as_path();
        fs::create_dir(root).unwrap();
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(root.join("migrations")).unwrap();
        fs::write(root.join("main.py"), "def answer():\n    return 40\n").unwrap();
        fs::write(
            root.join("migrations/schema.sql"),
            "CREATE TABLE account (id integer primary key);\n",
        )
        .unwrap();
        let mut policy: Value = serde_json::from_str(include_str!(
            "../../../../packages/core/src/config-defaults-v1.json"
        ))
        .unwrap();
        policy["version"] = json!(2);
        policy["selectionMode"] = json!("globs-v1");
        policy["include"] = json!(["**/*.sql", "**/*.py"]);
        policy["docsDirs"] = json!([]);
        policy["languages"] = json!({"typescript":"off","python":"on","markdown":"off","sql":"on"});
        let configuration = workspace.join("config.json");
        fs::write(&configuration, policy.to_string()).unwrap();
        fn git(root: &Path, args: &[&str]) {
            assert!(
                Command::new("git")
                    .current_dir(root)
                    .args([
                        "-c",
                        "maintenance.auto=false",
                        "-c",
                        "core.hooksPath=/dev/null"
                    ])
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        git(root, &["init", "--template=", "-q"]);
        fs::create_dir(root.join(".git/hooks")).unwrap();
        fs::create_dir(root.join(".git/info")).unwrap();
        fs::write(root.join(".git/info/exclude"), "/.semctx/\n").unwrap();
        git(root, &["add", "--", "migrations/schema.sql", "main.py"]);
        git(
            root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-qm",
                "schema",
            ],
        );
        let anchor = FirstIndexWorkspace::from_root(root).unwrap();
        assert!(matches!(
            record_first(&anchor, true, Companion::SQL).unwrap(),
            Outcome::Recorded { .. }
        ));
        let state = root.join(STATE_PATH);
        let baseline = fs::read(&state).unwrap();
        let database = root.join(DATABASE_PATH);
        let old_indexed_at =
            capture_index_generation(&database).unwrap().metadata()["indexed_at"].clone();

        let repeat = Repeat::capture(&anchor).unwrap();
        let snapshot = index_snapshot(&repeat.prepared).unwrap();
        let refusal = repeat.replace_index(&snapshot, || {
            assert!(workspace.join("semctx.db-journal").is_file());
            fs::write(&configuration, format!("{policy} "))?;
            Ok(())
        });
        assert!(
            refusal
                .unwrap_err()
                .to_string()
                .contains("mixed inputs changed")
        );
        assert_eq!(
            capture_index_generation(&database).unwrap().metadata()["indexed_at"],
            old_indexed_at
        );
        assert_eq!(fs::read(&state).unwrap(), baseline);
        require_sql_journals_absent(root).unwrap();
        fs::write(&configuration, policy.to_string()).unwrap();

        let repeat = Repeat::capture(&anchor).unwrap();
        let snapshot = index_snapshot(&repeat.prepared).unwrap();
        repeat.replace_index(&snapshot, || Ok(())).unwrap();
        let refusal = repeat.publish(|| {
            assert!(fs::read_dir(&workspace)?.any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".verification-state-")
            }));
            fs::create_dir(workspace.join("semantic"))?;
            Ok(())
        });
        assert!(refusal.is_err());
        assert_eq!(fs::read(&state).unwrap(), baseline);
        fs::remove_dir(workspace.join("semantic")).unwrap();

        let mut altered = repeat.prepared.rows.clone();
        let mut metadata = repeat.prepared.metadata.clone();
        metadata.insert("indexed_commit".into(), "refused-witness".into());
        altered["metadata"] = json!(metadata);
        let altered = serde_json::from_value(altered).unwrap();
        let refusal = repeat.publish(|| {
            let generation = capture_index_generation(&database)?;
            replace_index_generation(&database, &generation, &altered)?;
            Ok(())
        });
        assert!(
            refusal
                .unwrap_err()
                .to_string()
                .contains("database changed after generation")
        );
        assert_eq!(
            capture_index_generation(&database).unwrap().metadata()["indexed_commit"],
            "refused-witness"
        );
        assert_eq!(fs::read(&state).unwrap(), baseline);
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
    }
}
