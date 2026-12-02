#![cfg(unix)]

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) {
    let result = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .expect("Git is available");
    assert!(result.status.success(), "{result:?}");
}

fn run(root: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .env("PATH", "/usr/bin:/bin")
        .args(["index", "--record", "--json"])
        .output()
        .expect("native CLI starts")
}

#[test]
fn records_first_sql_baseline_and_refuses_hidden_worktree_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join(".semctx")).unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        include_str!(
            "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root.join("schema.sql"),
        "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
    )
    .unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["add", ".gitignore", "schema.sql"]);
    git(
        &root,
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
    git(&root, &["update-index", "--assume-unchanged", "schema.sql"]);
    fs::write(
        root.join("schema.sql"),
        "CREATE TABLE hidden (id integer);\n",
    )
    .unwrap();
    let refused = run(&root);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(!root.join(".semctx/semctx.db").exists());
    assert!(!root.join(".semctx/verification-state.json").exists());

    fs::write(
        root.join("schema.sql"),
        "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
    )
    .unwrap();
    git(
        &root,
        &["update-index", "--no-assume-unchanged", "schema.sql"],
    );
    let output = run(&root);
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verification"]["recorded"], true);
    assert_eq!(report["verification"]["report"]["verdict"], "PASS");
    assert_eq!(
        report["verification"]["report"]["unknowns"],
        serde_json::json!(["No changes detected in the diff."])
    );
    let state: Value =
        serde_json::from_slice(&fs::read(root.join(".semctx/verification-state.json")).unwrap())
            .unwrap();
    assert_eq!(state["version"], 3);
    assert_eq!(
        state["verdict"],
        report["verification"]["report"]["verdict"]
    );
    assert_eq!(
        state["headCommit"],
        report["freshnessSeal"]["indexedHeadCommit"]
    );
    assert!(root.join(".semctx/semctx.db").is_file());
}
