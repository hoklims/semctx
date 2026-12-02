#![cfg(all(unix, feature = "native-only"))]

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn change_verify_matches_bun_without_recording_or_changing_evidence() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "fixture@example.test"]);
    git(&["config", "user.name", "Fixture"]);
    let reference = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let run = |command: &mut Command, args: &[&str]| {
        command
            .current_dir(root)
            .env("NO_COLOR", "1")
            .args(args)
            .output()
            .unwrap()
    };
    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(
        root.join("migrations/001.sql"),
        "CREATE TABLE account (id INTEGER PRIMARY KEY);\n",
    )
    .unwrap();
    let output = run(Command::new("bun").arg(&reference), &["init", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let workspace = root.join(".semctx");
    let change = "change change.account\n  statement: Confirm the accounting change\n  status: active\n  requires_evidence: evidence.account\n";
    fs::create_dir_all(workspace.join("semantic/changes")).unwrap();
    fs::create_dir_all(workspace.join("working")).unwrap();
    fs::write(
        workspace.join("semantic/changes/change.account.sem"),
        change,
    )
    .unwrap();
    fs::write(
        workspace.join("semantic/evidence.sem"),
        "evidence evidence.account\n  statement: Query is reviewed\n  status: proposed\n",
    )
    .unwrap();
    fs::write(workspace.join("working/active-change.sem"), change).unwrap();
    git(&["add", "-f", ".semctx/semantic", "migrations/001.sql"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "authored change with pending evidence"]);
    let output = run(Command::new("bun").arg(&reference), &["index", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert!(workspace.join("semctx.db").is_file());
    let git_executable = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|path| path.join("git"))
        .find(|path| path.is_file())
        .unwrap()
        .canonicalize()
        .unwrap();
    let git_only = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(git_executable, git_only.path().join("git")).unwrap();
    let state = || {
        [
            "semctx.db",
            "semctx.db-wal",
            "semctx.db-shm",
            "verification-state.json",
            "working/active-change.sem",
            "semantic/evidence.sem",
            "semantic/changes/change.account.sem",
            "../.git/index",
        ]
        .map(|p| fs::read(workspace.join(p)).ok())
    };
    let compare = |verb: &str, args: &[&str], code| {
        let before = state();
        let mut argv = vec!["change", verb];
        argv.extend(args);
        let expected = run(Command::new("bun").arg(&reference), &argv);
        let actual = run(
            Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", git_only.path()),
            &argv,
        );
        assert_eq!(expected.status.code(), Some(code), "{args:?} {expected:?}");
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(
            actual.stdout,
            expected.stdout,
            "{args:?}\nactual: {}\nexpected: {}",
            String::from_utf8_lossy(&actual.stdout),
            String::from_utf8_lossy(&expected.stdout)
        );
        assert_eq!(actual.stderr, expected.stderr, "{args:?}");
        assert_eq!(state(), before);
        actual.stdout
    };
    let report: serde_json::Value =
        serde_json::from_slice(&compare("verify", &["Account", "--json"], 0)).unwrap();
    assert_eq!(report["verdict"], "PARTIAL");
    assert_eq!(report["underlying"]["verdict"], "PASS");
    compare("verify", &["change.account", "--fail-on", "partial"], 3);
    compare("verify", &["missing", "--json"], 1);
    compare("verify", &[], 1);

    compare("close", &["Account", "--json"], 1);
    compare("close", &["missing", "--json"], 1);
    compare("close", &["goal.account", "--json"], 1);
    compare("close", &["--json"], 1);

    let before = state();
    let range = run(
        Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", git_only.path()),
        &[
            "change",
            "verify",
            "change.account",
            "--base",
            "HEAD",
            "--json",
        ],
    );
    assert_eq!(range.status.code(), Some(2));
    assert!(range.stdout.is_empty());
    assert_eq!(
        range.stderr,
        b"semctx: command or repository outside native preview scope\n"
    );
    assert_eq!(state(), before);

    fs::write(
        workspace.join("semantic/evidence.sem"),
        "evidence evidence.account\n  statement: Query is reviewed\n  status: tested\n",
    )
    .unwrap();
    git(&["add", "-f", ".semctx/semantic/evidence.sem"]);
    git(&["commit", "-qm", "record tested evidence"]);
    let output = run(Command::new("bun").arg(&reference), &["index", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&compare(
        "verify",
        &["change.account", "--format=json", "--fail-on=partial"],
        0,
    ))
    .unwrap();
    assert_eq!(report["verdict"], "VERIFIED");
    compare("verify", &["change.account"], 0);
    for arguments in [
        &["change", "close", "change.account", "--json"][..],
        &[
            "change",
            "close",
            "change.account",
            "--json",
            "--superseded",
        ][..],
    ] {
        let before = state();
        let actual = run(
            Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", git_only.path()),
            arguments,
        );
        assert_eq!(actual.status.code(), Some(2), "{actual:?}");
        assert!(actual.stdout.is_empty());
        assert_eq!(
            actual.stderr,
            b"semctx: command or repository outside native preview scope\n"
        );
        assert_eq!(state(), before);
    }
    assert!(!workspace.join("verification-state.json").exists());
}
