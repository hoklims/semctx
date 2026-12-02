#![cfg(all(any(unix, windows), feature = "native-only"))]

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn semantic_render_matches_bun_without_writing_semantic_inputs() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let source = root.join(".semctx/semantic/motivation.sem");
    let working = root.join(".semctx/working/active-change.sem");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::create_dir_all(working.parent().unwrap()).unwrap();
    fs::write(
        &source,
        "goal goal.account\n  statement: Keep balances auditable\n  status: declared\n  serves: goal.z\n  serves: goal.a\n  file: ledger.sql\n  tag: z\n  tag: a\n\nchange change.account\n  statement: Versioned proposal\n  status: draft\n",
    )
    .unwrap();
    fs::write(
        &working,
        "change change.account\n  statement: Working revision\n  status: active\n  serves: goal.account\n  unknown: unknown.limit\n  file: ledger.sql\n  tag: active\n",
    )
    .unwrap();
    let reference = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let state = || {
        let counts = ["", ".semctx", ".semctx/semantic", ".semctx/working"]
            .map(|relative| fs::read_dir(root.join(relative)).unwrap().count());
        (
            fs::read(&source).unwrap(),
            fs::read(&working).unwrap(),
            counts,
        )
    };
    let compare = |args: &[&str], code| {
        let before = state();
        let run = |command: &mut Command| {
            command
                .current_dir(root)
                .env("NO_COLOR", "1")
                .args(["semantic", "render"])
                .args(args)
                .output()
                .unwrap()
        };
        let expected = run(Command::new("bun").arg(&reference));
        let actual = run(Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", ""));
        assert_eq!(expected.status.code(), Some(code), "{args:?} {expected:?}");
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(actual.stdout, expected.stdout, "{args:?}");
        assert_eq!(actual.stderr, expected.stderr, "{args:?}");
        assert_eq!(state(), before);
        actual.stdout
    };
    compare(&["goal.account"], 0);
    compare(&["goal.account", "--notation=ascii"], 0);
    let active = compare(&["change.account", "--notation", "ascii"], 0);
    assert!(
        String::from_utf8(active)
            .unwrap()
            .contains("Working revision")
    );
    compare(&["change.account", "--notation=unknown"], 0);
    compare(&["missing", "--notation", "ascii"], 1);
    compare(&[], 1);
    fs::write(&working, "# no active contract\n").unwrap();
    compare(&["goal.account", "--root", "."], 1);
}
