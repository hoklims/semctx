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

fn cli(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .output()
        .expect("native CLI starts")
}

fn run(root: &Path) -> std::process::Output {
    cli(root, &["index", "--record", "--json"])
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

#[test]
fn indexes_and_records_clean_docs_only_and_preserves_artifacts_on_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!("../../../packages/core/src/config-defaults-v1.json"),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    let readme = "# Accounts 🐙\n";
    let guide = "---\ntype: guide\nstatus: active\n---\n# Usage\n<Badge />\n";
    fs::write(root.join("README.md"), readme).unwrap();
    fs::write(root.join("docs/guide.mdx"), guide).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(
        &root,
        &["add", "-f", ".gitignore", "README.md", "docs/guide.mdx"],
    );
    let commit = |message| {
        git(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-qm",
                message,
            ],
        )
    };
    commit("ordinary documents");

    let database = workspace.join("semctx.db");
    let state = workspace.join("verification-state.json");
    let plain = cli(&root, &["index", "--json"]);
    assert!(plain.status.success(), "{plain:?}");
    let payload: Value = serde_json::from_slice(&plain.stdout).unwrap();
    assert_eq!(payload["nodeKinds"]["document"], 2);
    assert_eq!(payload["claims"], 0);
    assert!(!state.exists());
    let recorded = run(&root);
    assert!(recorded.status.success(), "{recorded:?}");
    let payload: Value = serde_json::from_slice(&recorded.stdout).unwrap();
    assert_eq!(payload["verification"]["recorded"], true);
    assert_eq!(payload["verification"]["report"]["verdict"], "PASS");
    assert_eq!(
        payload["verification"]["report"]["changedFiles"],
        serde_json::json!([])
    );
    let before = fs::read(&database).unwrap();
    let before_state = fs::read(&state).unwrap();
    let assert_refused = || {
        for args in [
            &["index", "--json"][..],
            &["index", "--record", "--json"][..],
        ] {
            let refused = cli(&root, args);
            assert!(!refused.status.success(), "{refused:?}");
            if cfg!(feature = "native-only") {
                assert_eq!(refused.status.code(), Some(2));
            }
            assert!(refused.stdout.is_empty());
            assert_eq!(fs::read(&database).unwrap(), before);
            assert_eq!(fs::read(&state).unwrap(), before_state);
        }
    };
    for (path, original) in [("README.md", readme), ("docs/guide.mdx", guide)] {
        fs::write(root.join(path), "# Edited without commit\n").unwrap();
        assert_refused();
        fs::write(root.join(path), original).unwrap();
    }
    fs::write(
        root.join("README.md"),
        "---\ncontradicts: [docs/guide.mdx#proof]\n---\n# Anchor intent\n",
    )
    .unwrap();
    git(&root, &["add", "-f", "README.md"]);
    commit("authored anchor");
    assert_refused();
}
