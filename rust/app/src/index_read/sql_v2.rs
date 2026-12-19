use crate::anchored_local_read::RetainedInput;
use crate::index_v2_shared::{recording_input, validate_sql_v2_generation};
use semctx_index_publication::EmptySemanticRead;
use semctx_index_snapshot::read_immutable_checkpointed_index;
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_sql_index::{capture_sql_v2_first, prepare_index};
use semctx_verification_state_native::{
    capture_baseline, capture_recordable_git_observation, verification_state_bytes,
};
use serde_json::Value;
use std::path::Path;

use super::baseline::{Failure, parse_meta, status_report};
use crate::index_v2_shared::canonical_recorded_time;

pub(crate) struct Assessment {
    pub(super) status: Value,
    pub(super) plane: Value,
    pub(crate) report: Value,
}

pub(crate) fn assess(root: &Path, version: &str) -> Result<Assessment, Failure> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let root = anchor.root_path();
    let workspace = anchor.current_workspace()?;
    let name = std::ffi::OsStr::new("config.json");
    let config = RetainedInput::open(workspace, name)?;
    let semantic = EmptySemanticRead::observe_at(workspace)
        .map_err(|_| "unsupported SQL v2 semantic inputs")?;
    semctx_sql_index::project_sql_v2_config(root, std::str::from_utf8(&config.bytes)?)?;
    let baseline = capture_baseline(root)?;
    let git = capture_recordable_git_observation(root)?;
    let capture = capture_sql_v2_first(root)?;
    if !git.1.is_empty()
        || capture["sqlV2Head"] != git.0["headCommit"]
        || capture["sqlV2RawConfig"].as_str().map(str::as_bytes) != Some(config.bytes.as_slice())
    {
        return Err("unsupported recorded SQL v2 observation".into());
    }
    let (metadata, raw) = read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
    let recorded_at = metadata
        .get("indexed_at")
        .filter(|text| canonical_recorded_time(text))
        .ok_or("unsupported SQL v2 index time")?;
    let expected = prepare_index(root, &capture, recorded_at, version)?;
    let rows = validate_sql_v2_generation(&metadata, raw, &expected)?;
    let report =
        semctx_verify_diff::compute_globs_v2_clean_diff(&git.1, &rows, &capture["config"])?;
    if report["verdict"] != "PASS"
        || verification_state_bytes(&recording_input(
            &git.0,
            &git.0,
            &git.0,
            &report,
            recorded_at,
        ))? != baseline.bytes()
    {
        return Err("unsupported SQL v2 verification baseline".into());
    }
    let plane = parse_meta(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .map(String::as_str),
    )?;
    let final_index = prepare_index(root, &capture, recorded_at, version)?;
    if final_index.seal != expected.seal
        || final_index.metadata != expected.metadata
        || capture_sql_v2_first(root)? != capture
        || capture_recordable_git_observation(root)? != git
    {
        return Err("SQL v2 source or seal changed during capture".into());
    }
    let workspace = anchor.current_workspace()?;
    if !config.matches(RetainedInput::open(workspace, name)?)?
        || !semantic.still_matches_at(workspace)
    {
        return Err("SQL v2 configuration or semantic inputs changed during capture".into());
    }
    let (metadata, raw) = read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
    validate_sql_v2_generation(&metadata, raw, &expected)?;
    baseline.revalidate(root)?;
    anchor.current_workspace()?;
    Ok(Assessment {
        status: status_report(expected.seal)?,
        plane,
        report,
    })
}

#[cfg(feature = "sql-v2-ordinary-record-preview")]
pub(crate) fn assess_rebuilt(root: &Path, version: &str) -> Result<Assessment, Failure> {
    assess_rebuilt_before_final_local_checks(root, version, || Ok(()))
}

#[cfg(feature = "sql-v2-ordinary-record-preview")]
fn assess_rebuilt_before_final_local_checks(
    root: &Path,
    version: &str,
    after_readback: impl FnOnce() -> std::io::Result<()>,
) -> Result<Assessment, Failure> {
    use crate::anchored_local_read::same_snapshot;
    use crate::index_record::{
        open_sql_v2_database, read_sql_v2_generation, require_sql_v2_database_identity,
    };
    use crate::index_v2_shared::require_sql_journals_absent;
    use crate::verify_clean::sql_v2::TrackedEditInputs;

    let anchor = FirstIndexWorkspace::from_root(root)?;
    let root = anchor.root_path();
    let baseline = capture_baseline(root)?;
    let inputs = TrackedEditInputs::capture(&anchor)?;
    let database = open_sql_v2_database(&anchor)?;
    let database_before = require_sql_v2_database_identity(&anchor, &database)?;
    let generation = read_sql_v2_generation(&anchor, &database)?;
    let at = generation
        .metadata()
        .get("indexed_at")
        .filter(|text| canonical_recorded_time(text))
        .ok_or("unsupported rebuilt SQL v2 index time")?;
    let expected = inputs.prepare_current(root, at, version)?;
    let rows = validate_sql_v2_generation(
        generation.metadata(),
        generation.raw_repository_rows()?,
        &expected,
    )?;
    let changes = inputs.co_changes(root)?;
    let report = inputs.rebuilt_report(&rows, &changes)?;
    let git = &inputs.current_git().0;
    if report["verdict"] != "WARN"
        || verification_state_bytes(&recording_input(git, git, git, &report, at))?
            != baseline.bytes()
    {
        return Err("unsupported rebuilt SQL v2 verification baseline".into());
    }
    let plane = parse_meta(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .map(String::as_str),
    )?;
    let status = status_report(expected.seal.clone())?;
    if status["verdict"] != "DIRTY_KNOWN" {
        return Err("expected a bound dirty SQL v2 generation".into());
    }
    if inputs.co_changes(root)? != changes {
        return Err("SQL v2 co-change history changed during review".into());
    }
    inputs.require_git_current(root)?;
    let generation = read_sql_v2_generation(&anchor, &database)?;
    validate_sql_v2_generation(
        generation.metadata(),
        generation.raw_repository_rows()?,
        &expected,
    )?;
    baseline.revalidate(root)?;
    after_readback()?;
    inputs.require_local_current(&anchor)?;
    require_sql_journals_absent(root)?;
    if !same_snapshot(
        &database_before,
        &require_sql_v2_database_identity(&anchor, &database)?,
    ) {
        return Err("rebuilt SQL v2 database changed before final report".into());
    }
    baseline.revalidate(root)?;
    Ok(Assessment {
        status,
        plane,
        report,
    })
}

#[cfg(all(test, feature = "sql-v2-ordinary-record-preview"))]
mod tests {
    use super::*;
    use std::{ffi::OsString, fs, process::Command};

    #[test]
    fn rebuilt_sql_v2_read_checks_local_inputs_and_database_after_readback() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(root.join("migrations")).unwrap();
        let migration = root.join("migrations/schema.sql");
        let batch = root.join("setup.bat");
        fs::write(&migration, "CREATE TABLE account (id integer);\n").unwrap();
        fs::write(&batch, "@echo baseline\r\n").unwrap();
        fs::write(root.join(".gitattributes"), "*.bat text eol=crlf\n").unwrap();
        for args in [
            &["init", "--template=", "-q"][..],
            &["config", "core.autocrlf", "false"],
            &[
                "add",
                "-f",
                "--",
                "migrations/schema.sql",
                "setup.bat",
                ".gitattributes",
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
        fs::write(root.join(".git/info/exclude"), "/.semctx/\n").unwrap();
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
        fs::write(workspace.join("config.json"), policy.to_string()).unwrap();
        let args = [
            "index",
            "--record",
            "--json",
            "--root",
            root.to_str().unwrap(),
        ]
        .map(OsString::from);
        assert!(matches!(
            crate::index_record::run(&args),
            Some(crate::index_record::Outcome::Recorded { .. })
        ));
        fs::write(&migration, "CREATE TABLE account (id bigint);\n").unwrap();
        assert!(matches!(
            crate::index_record::run(&args),
            Some(crate::index_record::Outcome::Recorded { .. })
        ));
        let version = crate::index_v2_shared::tool_version().unwrap();
        let current = assess_rebuilt(root, &version).unwrap();
        assert_eq!(current.status["verdict"], "DIRTY_KNOWN");
        assert_eq!(current.report["verdict"], "WARN");
        let database = workspace.join("semctx.db");
        let state = workspace.join("verification-state.json");
        let old_database = fs::read(&database).unwrap();
        let old_state = fs::read(&state).unwrap();

        let changed_source = assess_rebuilt_before_final_local_checks(root, &version, || {
            fs::write(&batch, "@echo changed\r\n")
        });
        assert!(
            changed_source
                .err()
                .unwrap()
                .to_string()
                .contains("tracked local inputs changed")
        );
        assert_eq!(fs::read(&database).unwrap(), old_database);
        assert_eq!(fs::read(&state).unwrap(), old_state);
        fs::write(&batch, "@echo baseline\r\n").unwrap();

        let switched_database = assess_rebuilt_before_final_local_checks(root, &version, || {
            let other = workspace.join("replacement.db");
            fs::write(&other, &old_database)?;
            fs::rename(other, &database)
        });
        let error = switched_database.err().unwrap().to_string();
        assert!(error.contains("database identity changed"), "{error}");
        assert_eq!(fs::read(&database).unwrap(), old_database);
        assert_eq!(fs::read(&state).unwrap(), old_state);
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
    }
}
