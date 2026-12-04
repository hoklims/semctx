#![cfg(all(any(unix, windows), feature = "native-only"))]

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn change_inspect_matches_bun_without_changing_the_working_or_versioned_contract() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let versioned = root.join(".semctx/semantic/changes/change.account.sem");
    let working = root.join(".semctx/working/active-change.sem");
    fs::create_dir_all(versioned.parent().unwrap()).unwrap();
    fs::create_dir_all(working.parent().unwrap()).unwrap();
    fs::write(
        &versioned,
        "change change.account\n  statement: Versioned proposal\n  status: draft\n",
    )
    .unwrap();
    let reference = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let state = || {
        (
            fs::read(&versioned).ok(),
            fs::read(&working).ok(),
            fs::read_dir(root.join(".semctx")).unwrap().count(),
        )
    };
    let compare = |args: &[&str], code| {
        let before = state();
        let run = |command: &mut Command| {
            command
                .current_dir(root)
                .env("NO_COLOR", "1")
                .args(["change", "inspect"])
                .args(args)
                .output()
                .unwrap()
        };
        let expected = run(Command::new("bun").arg(&reference));
        let actual = run(Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", ""));
        assert_eq!(expected.status.code(), Some(code), "{args:?} {expected:?}");
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(actual.stdout, expected.stdout);
        assert_eq!(actual.stderr, expected.stderr);
        assert_eq!(state(), before);
        actual.stdout
    };
    compare(&["account", "--json"], 0);
    compare(&["missing", "--json"], 1);
    compare(&["Empty"], 1);
    compare(&["empty.account", "--json"], 0);
    compare(&["account.empty", "--json"], 0);
    compare(&["change.empty"], 1);
    compare(&["account..retry"], 1);
    compare(&["change.account..retry"], 1);
    compare(&["change..account"], 1);
    compare(&["change.account."], 1);
    compare(&["goal.account"], 1);
    compare(&[], 1);
    fs::write(&working, "change change.account\n  statement: Working revision\n  status: active\n  serves: goal.z\n  serves: goal.a\n  file: readme.md\n  tag: z\n  tag: a\n").unwrap();
    let overlay = compare(&["Account", "--json"], 0);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&overlay).unwrap()["statement"],
        "Working revision"
    );
    compare(&["change.account"], 0);
    fs::write(&working, "# no active contract\n").unwrap();
    compare(&["account", "--json"], 1);
    compare(&["account", "--root", "."], 1);
    compare(&["account", "--root", root.to_str().unwrap()], 1);
}
