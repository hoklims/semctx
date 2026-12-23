#![cfg(feature = "native-only")]

use serde_json::{Value, json};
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

fn cli(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn verifies_a_bound_clean_mixed_index_without_accepting_writes_or_drift() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fs::create_dir(root.join(".semctx")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        include_str!("../../../../packages/core/src/config-defaults-v1.json"),
    )
    .unwrap();
    let guide = "# Prior rule\n\n## Balance\n<Badge />\n";
    fs::write(root.join("docs/guide.mdx"), guide).unwrap();
    fs::write(
        root.join("docs/policy.md"),
        "---\nstatus: deprecated\ncontradicts: [docs/guide.mdx#balance]\n---\n# Rule\n",
    )
    .unwrap();
    let migration = "create table ledger (amount integer);\n-- @constraint stored-amount: Keep amounts integral\n";
    let migration_path = root.join("migrations/001_ledger.sql");
    fs::write(&migration_path, migration).unwrap();
    git(root, &["init", "-q"]);
    git(root, &["config", "core.autocrlf", "false"]);
    git(root, &["add", "-f", ".gitignore", "docs", "migrations"]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "mixed source baseline",
        ],
    );
    let indexed = cli(root, &["index", "--json"]);
    assert!(indexed.status.success(), "{indexed:?}");
    let db = root.join(".semctx/semctx.db");
    let prior = fs::read(&db).unwrap();
    let baseline = root.join(".semctx/verification-state.json");

    let verify = || cli(root, &["verify", "diff", "--json"]);
    let report = verify();
    assert!(report.status.success(), "{report:?}");
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(report["verdict"], "PASS");
    assert_eq!(report["changedFiles"], json!([]));
    assert_eq!(
        report["unknowns"],
        json!([
            "No changes detected in the diff.",
            "Authored references name targets this repository does not contain: doc:docs/policy.md -(contradicts)-> doc:docs/guide.mdx#balance."
        ])
    );

    let assert_refused = |output: Output| {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("INVALID_TASK_INPUT"),
            "{output:?}"
        );
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(fs::read(&db).unwrap(), prior);
        assert!(!baseline.exists());
    };
    assert_refused(cli(root, &["verify", "diff", "--record", "--json"]));
    fs::write(root.join("untracked.md"), "# outside the snapshot\n").unwrap();
    assert_refused(verify());
    fs::remove_file(root.join("untracked.md")).unwrap();

    fs::write(root.join("docs/guide.mdx"), format!("{guide}\n")).unwrap();
    git(root, &["add", "docs/guide.mdx"]);
    assert_refused(verify());
    git(root, &["restore", "--staged", "--", "docs/guide.mdx"]);
    fs::write(root.join("docs/guide.mdx"), guide).unwrap();

    fs::write(&migration_path, format!("{migration}-- changed\n")).unwrap();
    assert_refused(verify());
    fs::write(&migration_path, migration).unwrap();

    assert!(verify().status.success());
    assert_eq!(fs::read(&db).unwrap(), prior);
    assert!(!baseline.exists());
}
