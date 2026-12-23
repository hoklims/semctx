#![cfg(all(feature = "native-only", any(unix, windows)))]

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_semctx");

fn doctor(root: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .current_dir(root)
        .env("NO_COLOR", "1")
        .arg("doctor")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn reports_an_uninitialized_workspace_with_the_native_runtime() {
    let directory = tempfile::tempdir().unwrap();
    let output = doctor(directory.path(), &["--json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stderr.is_empty());
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["healthy"], false);
    assert_eq!(
        json["checks"][1],
        serde_json::json!({"name":"workspace", "ok":false, "detail":"run 'semctx init'"}),
    );
    let runtime = json["checks"][2]["detail"].as_str().unwrap();
    assert!(runtime.starts_with("rust native ("), "{runtime}");
    assert!(!directory.path().join(".semctx").exists());
}

#[cfg(unix)]
#[test]
fn distinguishes_fresh_and_staged_sql_without_writing_the_workspace() {
    use std::fs;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    fs::create_dir(root.join(".semctx")).unwrap();
    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        include_str!(
            "../../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    let path = "migrations/001.sql";
    let sql = root.join(path);
    fs::write(&sql, "CREATE TABLE account (id integer);\n").unwrap();
    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["config", "core.hooksPath", ".semctx/disabled-hooks"]);
    git(&["add", "-f", ".gitignore", path]);
    git(&[
        "-c",
        "user.name=Doctor",
        "-c",
        "user.email=doctor@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "base",
    ]);
    let indexed = Command::new(BIN)
        .current_dir(root)
        .args(["index", "--record", "--json"])
        .output()
        .unwrap();
    assert!(indexed.status.success(), "{indexed:?}");
    let read_workspace = || {
        let workspace = root.join(".semctx");
        let mut files = fs::read_dir(&workspace)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        files.sort();
        (
            files,
            fs::read(workspace.join("semctx.db")).unwrap(),
            fs::read(workspace.join("verification-state.json")).unwrap(),
        )
    };
    let before = read_workspace();
    let fresh = doctor(root, &["--json"]);
    assert_eq!(fresh.status.code(), Some(1), "{fresh:?}");
    let fresh: Value = serde_json::from_slice(&fresh.stdout).unwrap();
    assert_eq!(fresh["checks"][3]["status"], "degraded");
    assert!(
        fresh["checks"][3]["detail"]
            .as_str()
            .unwrap()
            .ends_with("binding valid, freshness FRESH, coverage partial")
    );
    assert_eq!(read_workspace(), before);

    fs::write(&sql, "CREATE TABLE account (id integer NOT NULL);\n").unwrap();
    git(&["add", "--", path]);
    let index = fs::read(root.join(".git/index")).unwrap();
    let staged = doctor(root, &["--json"]);
    assert_eq!(staged.status.code(), Some(1), "{staged:?}");
    assert!(staged.stderr.is_empty());
    let staged: Value = serde_json::from_slice(&staged.stdout).unwrap();
    assert_eq!(staged["checks"][3]["status"], "blocked");
    assert!(staged["checks"][3]["detail"].as_str().unwrap().ends_with(
        "binding valid, freshness UNSEALED, coverage insufficient; SEMANTIC_LIFECYCLE_INVALID",
    ));
    let text = doctor(root, &[]);
    assert_eq!(text.status.code(), Some(1), "{text:?}");
    assert!(String::from_utf8_lossy(&text.stdout).starts_with("\nDoctor\n  [ok ] cli"));
    assert_eq!(text.stderr, b"ERROR workspace has issues (see above)\n");
    assert_eq!(read_workspace(), before);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);

    fs::write(&sql, "CREATE TABLE account (id integer DEFAULT 1);\n").unwrap();
    let partially_staged = doctor(root, &["--json"]);
    assert_eq!(
        partially_staged.status.code(),
        Some(1),
        "{partially_staged:?}"
    );
    assert!(partially_staged.stderr.is_empty());
    let partially_staged: Value = serde_json::from_slice(&partially_staged.stdout).unwrap();
    assert_eq!(partially_staged["healthy"], false);
    assert_eq!(partially_staged["checks"][3]["status"], "blocked");
    assert!(
        partially_staged["checks"][3]["detail"]
            .as_str()
            .unwrap()
            .ends_with(
                "binding valid, freshness UNSEALED, coverage insufficient; SEMANTIC_LIFECYCLE_INVALID",
            )
    );
    assert_eq!(read_workspace(), before);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}
