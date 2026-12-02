#![cfg(unix)]

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const MIGRATION: &str =
    "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n";

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn native(root: &Path, args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .args(args)
        .env("PATH", "/usr/bin:/bin")
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    output
}

#[test]
fn matches_recorded_bun_formats_and_state_after_rebuilt_dirty_sql_index() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!(
            "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(root.join("schema.sql"), MIGRATION).unwrap();
    fs::write(
        root.join("invoice.sql"),
        "CREATE TABLE invoice (id integer);\n",
    )
    .unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["add", ".gitignore", "schema.sql", "invoice.sql"]);
    git(&root, &["commit", "-qm", "fixture"]);
    native(&root, &["index", "--record", "--json"]);
    let state_path = workspace.join("verification-state.json");
    let clean_state = fs::read(&state_path).unwrap();
    for (args, expected) in [
        (
            &["verify", "diff"][..],
            include_bytes!("fixtures/verify-output/healthy-text.stdout").as_slice(),
        ),
        (
            &["verify", "diff", "--format"][..],
            include_bytes!("fixtures/verify-output/healthy-text.stdout").as_slice(),
        ),
        (
            &["verify", "diff", "--format", "github"][..],
            include_bytes!("fixtures/verify-output/healthy-github.stdout").as_slice(),
        ),
    ] {
        let output = native(&root, args);
        assert_eq!(output.stdout, expected, "{args:?}");
        assert!(output.stderr.is_empty());
    }
    assert_eq!(fs::read(&state_path).unwrap(), clean_state);

    fs::write(
        root.join("schema.sql"),
        MIGRATION.replace("id integer", "id text"),
    )
    .unwrap();
    native(&root, &["index", "--json"]);
    assert_eq!(fs::read(&state_path).unwrap(), clean_state);
    let output = native(&root, &["verify", "diff", "--format", "text"]);
    assert_eq!(
        output.stdout,
        include_bytes!("fixtures/verify-output/dirty-text.stdout")
    );
    assert!(output.stderr.is_empty());
    assert_eq!(fs::read(&state_path).unwrap(), clean_state);

    let output = native(&root, &["verify", "diff", "--root", ".", "--record"]);
    assert_eq!(
        output.stdout,
        include_bytes!("fixtures/verify-output/dirty-text-recorded.stdout")
    );
    assert!(output.stderr.is_empty());
    let clean: Value = serde_json::from_slice(&clean_state).unwrap();
    let recorded: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_ne!(recorded["analyzedSourceHash"], clean["analyzedSourceHash"]);
    assert_eq!(recorded["verdict"], "PASS");

    let output = native(&root, &["verify", "diff", "--record", "--format", "github"]);
    assert_eq!(
        output.stdout,
        include_bytes!("fixtures/verify-output/healthy-github.stdout")
    );
    assert!(output.stderr.is_empty());
    let final_state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(
        final_state["analyzedSourceHash"],
        recorded["analyzedSourceHash"]
    );
    assert_eq!(final_state["verdict"], "PASS");
}
