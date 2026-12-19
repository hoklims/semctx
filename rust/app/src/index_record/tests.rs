use std::{fs, process::Command};

use semctx_index_write::write_initial_index;
use semctx_sql_index::{capture, prepare_index};
use semctx_verification_state_native::{capture_recordable_git_observation, publish_first};
use serde_json::json;

use super::types::{Baseline, DATABASE_PATH, STATE_PATH};
use super::verify::verify_rebuilt_index;
use crate::index_v2_shared::missing;

#[cfg(all(feature = "native-only", unix))]
#[test]
fn sql_v2_refuses_generation_drift_after_first_index_publication() {
    use std::error::Error;
    use std::path::Path;

    use semctx_index_write::{capture_index_generation, replace_index_generation};
    use serde_json::Value;

    use super::verify::check_complete_sql_generation;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(
        root.join("migrations/001.sql"),
        "CREATE TABLE account (id INTEGER);\n",
    )
    .unwrap();
    let mut policy: Value = serde_json::from_str(include_str!(
        "../../../../packages/core/src/config-defaults-v1.json"
    ))
    .unwrap();
    policy["version"] = json!(2);
    policy["selectionMode"] = json!("globs-v1");
    policy["include"] = json!(["migrations/001.sql"]);
    policy["docsDirs"] = json!([]);
    policy["languages"] = json!({"typescript":"off","python":"off","markdown":"off","sql":"on"});
    fs::write(workspace.join("config.json"), policy.to_string()).unwrap();
    for args in [
        &["init", "--template=", "-q"][..],
        &["config", "core.autocrlf", "false"],
        &["add", "-f", "--", "migrations/001.sql"],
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
    let capture = semctx_sql_index::capture_sql_v2_first;
    fs::create_dir_all(root.join(".git/info")).unwrap();
    fs::create_dir(root.join(".git/hooks")).unwrap();
    fs::write(root.join(".git/info/exclude"), "/.semctx/\n").unwrap();
    let evidence = capture_recordable_git_observation(root).unwrap();
    let inputs = capture(root).unwrap();
    let time = "2026-01-01T00:00:00.000Z";
    let prepared = prepare_index(root, &inputs, time, "semctx-test").unwrap();
    let mut snapshot = prepared.rows.clone();
    snapshot["metadata"] = json!(prepared.metadata);
    let database = root.join(DATABASE_PATH);
    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).unwrap();

    let keys = [
        "edge_count",
        "indexed_at",
        "indexed_commit",
        "indexed_repository_graph_hash",
        "node_count",
        "unrelated_extra",
    ];
    let phases = ["before verification", "after report", "staged v3"];
    for (key, phase) in keys
        .into_iter()
        .flat_map(|key| phases.map(|phase| (key, phase)))
    {
        anchor
            .publish_first_if(&serde_json::from_value(snapshot.clone()).unwrap(), |_| {
                Ok(())
            })
            .unwrap();
        check_complete_sql_generation(root, &prepared).unwrap();
        let mut changed = snapshot.clone();
        changed["metadata"][key] = json!("changed");
        let changed = serde_json::from_value(changed).unwrap();
        let mutate = || -> Result<Vec<u8>, Box<dyn Error>> {
            let before = capture_index_generation(&database)?;
            replace_index_generation(&database, &before, &changed)?;
            Ok(fs::read(&database)?)
        };
        let bytes = std::cell::RefCell::new(None);
        if phase == "before verification" {
            bytes.replace(Some(mutate().unwrap()));
        }
        let observations = std::cell::Cell::new(0);
        let capture_and_drift = |root: &Path| {
            let calls = observations.get() + 1;
            observations.set(calls);
            if phase == "after report" && calls == 2 {
                bytes.replace(Some(mutate()?));
            }
            capture(root)
        };
        let result = verify_rebuilt_index(
            root,
            capture_and_drift,
            &prepared,
            &evidence,
            &inputs,
            &Baseline::Absent,
            |input| {
                assert_eq!(phase, "staged v3", "unexpected v3 publication for {key}");
                semctx_verification_state_native::publish_first_in_workspace_with_stage_if(
                    anchor.current_workspace()?,
                    input,
                    |stage| {
                        assert!(workspace.join(stage).is_file());
                        bytes.replace(Some(
                            mutate().map_err(|error| std::io::Error::other(error.to_string()))?,
                        ));
                        check_complete_sql_generation(root, &prepared)
                            .map_err(|error| std::io::Error::other(error.to_string()))?;
                        Ok(())
                    },
                )
            },
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("SQL index metadata changed"),
            "{key} {phase}"
        );
        assert_eq!(fs::read(&database).unwrap(), bytes.into_inner().unwrap());
        assert!(missing(&root.join(STATE_PATH)));
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 2);
        assert_eq!(capture_recordable_git_observation(root).unwrap(), evidence);
        fs::remove_file(&database).unwrap();
    }
    #[cfg(feature = "sql-v2-ordinary-record-preview")]
    {
        use super::sql_v2_repeat;
        use super::types::index_snapshot;
        use crate::index_v2_shared::recording_input;

        let previous = index_snapshot(&prepared).unwrap();
        anchor.publish_first_if(&previous, |_| Ok(())).unwrap();
        let report = semctx_verify_diff::compute_globs_v2_clean_diff(
            &evidence.1,
            &prepared.rows,
            &inputs["config"],
        )
        .unwrap();
        let initial = recording_input(&evidence.0, &evidence.0, &evidence.0, &report, time);
        semctx_verification_state_native::publish_first(root, &initial).unwrap();
        let baseline = semctx_verification_state_native::capture_baseline(root).unwrap();
        let current_time = "2026-01-02T00:00:00.000Z";
        let current = prepare_index(root, &inputs, current_time, "semctx-test").unwrap();
        let repeat =
            sql_v2_repeat::Repeat::capture(&anchor, &baseline, &evidence, &inputs, &current)
                .unwrap();
        let updated = index_snapshot(&current).unwrap();
        let config = workspace.join("config.json");
        let failure = repeat.replace_index_with(&updated, || {
            assert!(workspace.join("semctx.db-journal").is_file());
            fs::write(&config, format!("{policy} "))?;
            Ok(())
        });
        assert!(
            failure
                .unwrap_err()
                .to_string()
                .contains("SQL v2 inputs changed")
        );
        check_complete_sql_generation(root, &prepared).unwrap();
        assert_eq!(fs::read(root.join(STATE_PATH)).unwrap(), baseline.bytes());
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
        fs::write(&config, policy.to_string()).unwrap();
        let repeat =
            sql_v2_repeat::Repeat::capture(&anchor, &baseline, &evidence, &inputs, &current)
                .unwrap();
        repeat.replace_index(&updated).unwrap();
        let input = recording_input(&evidence.0, &evidence.0, &evidence.0, &report, current_time);
        let failure = repeat.replace_baseline_with(&input, || {
            assert!(fs::read_dir(&workspace)?.any(|entry| {
                entry.is_ok_and(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".verification-state-")
                })
            }));
            fs::write(&config, format!("{policy} "))?;
            Ok(())
        });
        assert!(
            failure
                .unwrap_err()
                .to_string()
                .contains("SQL v2 local configuration or semantic inputs changed")
        );
        assert_eq!(fs::read(root.join(STATE_PATH)).unwrap(), baseline.bytes());
        fs::write(&config, policy.to_string()).unwrap();
        let mut changed = snapshot.clone();
        changed["metadata"] = json!(current.metadata);
        changed["metadata"]["node_count"] = json!("99");
        let changed = serde_json::from_value(changed).unwrap();
        let failure = repeat.replace_baseline_with(&input, || {
            let before = capture_index_generation(&database)?;
            replace_index_generation(&database, &before, &changed)?;
            Ok(())
        });
        assert!(
            failure
                .unwrap_err()
                .to_string()
                .contains("database changed after generation")
        );
        assert_eq!(fs::read(root.join(STATE_PATH)).unwrap(), baseline.bytes());
        assert_eq!(
            capture_index_generation(&database).unwrap().metadata()["node_count"],
            "99"
        );
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
    }
}

#[cfg(all(feature = "native-only", unix))]
#[test]
fn sql_v2_staged_first_index_refuses_late_wal_entry() {
    use crate::index_v2_shared::require_sql_journals_absent;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let workspace = root.join(".semctx");
    std::fs::create_dir(&workspace).unwrap();
    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).unwrap();
    let snapshot = serde_json::from_value(json!({
        "graph":{"nodes":[],"edges":[]},"evidence":[],"claims":[],"metadata":{}
    }))
    .unwrap();
    let wal = workspace.join("semctx.db-wal");
    let failure = anchor
        .publish_first_if(&snapshot, |stage| {
            assert!(stage.join("semctx.db").is_file());
            assert!(missing(&workspace.join("semctx.db")));
            std::fs::write(&wal, b"incumbent journal entry")?;
            require_sql_journals_absent(root)?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(failure.to_string(), "SQL journal sidecar is present");
    assert_eq!(std::fs::read(&wal).unwrap(), b"incumbent journal entry");
    assert!(missing(&workspace.join("semctx.db")));
    assert!(missing(&root.join(STATE_PATH)));
    assert_eq!(std::fs::read_dir(&workspace).unwrap().count(), 1);
}

#[test]
fn refuses_changed_rows_with_original_metadata_and_changed_semantic_inputs() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let config = include_str!(
        "../../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
    );
    fs::create_dir(root.join(".semctx")).unwrap();
    fs::write(root.join(".semctx/config.json"), config).unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root.join("schema.sql"),
        "-- @constraint unique-account: account is unique\n",
    )
    .unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "core.autocrlf", "false"],
        &["add", ".gitignore", "schema.sql"],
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
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    let evidence = capture_recordable_git_observation(&root).unwrap();
    let inputs = capture(&root).unwrap();
    let time = "2026-01-01T00:00:00.000Z";
    let prepared = prepare_index(&root, &inputs, time, "semctx-test").unwrap();
    let mut rows = prepared.rows.clone();
    rows["metadata"] = json!(prepared.metadata);
    let database = root.join(DATABASE_PATH);

    let mut tampered = rows.clone();
    tampered["claims"][0]["statement"] = json!("changed claim");
    write_initial_index(&database, &serde_json::from_value(tampered).unwrap()).unwrap();
    let error = verify_rebuilt_index(
        &root,
        capture,
        &prepared,
        &evidence,
        &inputs,
        &Baseline::Absent,
        |input| publish_first(&root, input),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("analyzed index changed"),
        "{error}"
    );
    assert!(missing(&root.join(STATE_PATH)));
    fs::remove_file(&database).unwrap();

    write_initial_index(&database, &serde_json::from_value(rows).unwrap()).unwrap();
    fs::create_dir(root.join(".semctx/semantic")).unwrap();
    fs::write(
        root.join(".semctx/semantic/goals.sem"),
        "invalid semantic file\n",
    )
    .unwrap();
    assert!(
        verify_rebuilt_index(
            &root,
            capture,
            &prepared,
            &evidence,
            &inputs,
            &Baseline::Absent,
            |input| publish_first(&root, input),
        )
        .is_err()
    );
    assert!(missing(&root.join(STATE_PATH)));
}
