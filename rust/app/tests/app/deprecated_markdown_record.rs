#![cfg(all(unix, feature = "native-only"))]

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn deprecated_mdx_first_record_binds_the_readable_index_and_refuses_a_changed_baseline() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().canonicalize().unwrap();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!(
            "../../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root.join("old.mdx"),
        "---\nstatus: deprecated\n---\n# Old guide\n<Note />\n",
    )
    .unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["add", "--force", ".gitignore", "old.mdx"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit",
            "-qm",
            "docs",
        ],
    );
    let run = |args: &[&str]| -> Output {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .args(args)
            .env("NO_COLOR", "1")
            .output()
            .unwrap()
    };
    let output = run(&["index", "--record", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let record: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["claimKinds"]["deprecation"], 1);
    assert_eq!(record["verification"]["recorded"], true);
    assert_eq!(record["verification"]["report"]["verdict"], "PASS");
    let state_path = workspace.join("verification-state.json");
    let state = fs::read(&state_path).unwrap();
    let db_path = workspace.join("semctx.db");
    let database = fs::read(&db_path).unwrap();
    let output = run(&["verify", "diff", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report, record["verification"]["report"]);
    let output = run(&["status", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(fs::read(&state_path).unwrap(), state);
    assert_eq!(fs::read(&db_path).unwrap(), database);
    let mut baseline: Value = serde_json::from_slice(&state).unwrap();
    baseline["verdict"] = "BLOCK".into();
    let tampered = baseline.to_string();
    fs::write(&state_path, &tampered).unwrap();
    for args in [
        &["verify", "diff", "--json"][..],
        &["status", "--json"],
        &["index", "--record", "--json"],
    ] {
        let output = run(args);
        if matches!(args[0], "status" | "verify" | "index") {
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("INVALID_TASK_INPUT"),
                "{output:?}"
            );
        } else {
            assert_eq!(output.status.code(), Some(2), "{output:?}");
        }
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(fs::read_to_string(&state_path).unwrap(), tampered);
        assert_eq!(fs::read(&db_path).unwrap(), database);
    }
}
