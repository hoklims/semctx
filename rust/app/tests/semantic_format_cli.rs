#![cfg(all(any(unix, windows), feature = "native-only"))]

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn semantic_format_matches_bun_preview_and_invalid_source_without_writes() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let source = root.join(".semctx/semantic/motivation.sem");
    let canonical = root.join(".semctx/semantic/another.sem");
    let guidance = root.join(".semctx/semantic/guide.sem");
    let working = root.join(".semctx/working/active-change.sem");
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::create_dir_all(working.parent().unwrap()).unwrap();
    fs::write(&source, "# authored indication\nchange change.sample\n  rule: Exercise the goal\n  status: active\n  unknown: unknown.sample\n\ngoal goal.sample\n  statement: Keep balances auditable\n  serves: goal.z\n  implements: goal.b\n  serves: goal.a\n  file: ledger.sql\n  tag: z\n  tag: a\n").unwrap();
    fs::write(&canonical, "goal goal.another\n  statement: Canonical sample\n  status: declared\n  provenance: author\n").unwrap();
    fs::write(&guidance, "# retained scaffold\n").unwrap();
    fs::write(&working, "not a valid pointer, ignored by formatting\n").unwrap();
    let reference = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let state = || {
        (
            [&source, &canonical, &guidance, &working].map(|p| fs::read(p).unwrap()),
            ["", ".semctx", ".semctx/semantic", ".semctx/working"]
                .map(|p| fs::read_dir(root.join(p)).unwrap().count()),
        )
    };
    let compare = |args: &[&str], code| {
        let before = state();
        let run = |cmd: &mut Command| {
            cmd.current_dir(root)
                .env("NO_COLOR", "1")
                .args(["semantic", "format"])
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
    let report: serde_json::Value =
        serde_json::from_slice(&compare(&["--json", "--check"], 0)).unwrap();
    assert_eq!(report["outcomes"][1]["skipped"], true);
    assert_eq!(report["outcomes"][2]["changed"], true);
    compare(&[], 0);
    fs::write(
        &source,
        "goal goal.sample\n  statement: Keep balances auditable\n  status: declared\n  provenance: author\n  implements: goal.b\n  serves: goal.a\n  serves: goal.z\n  link: file:ledger.sql\n  tag: a\n  tag: z\n\nchange change.sample\n  statement: Exercise the goal\n  status: active\n  provenance: author\n  unknown: unknown.sample\n",
    )
    .unwrap();
    let report: serde_json::Value =
        serde_json::from_slice(&compare(&["--json", "--root", root.to_str().unwrap()], 0)).unwrap();
    assert_eq!(report["outcomes"][2]["changed"], false);
    compare(&[], 0);
    fs::write(&source, "frobnicate goal.sample\n").unwrap();
    compare(&["--json"], 1);

    for unsupported in [
        "relation relation.sample\n",
        "goal goal.sample\n  statement: Invalid link\n  link: file:\n",
    ] {
        fs::write(&source, unsupported).unwrap();
        let before = state();
        let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(root)
            .env("PATH", "")
            .args(["semantic", "format", "--json"])
            .output()
            .unwrap();
        assert_eq!(actual.status.code(), Some(2), "{unsupported}");
        assert!(actual.stdout.is_empty(), "{unsupported}");
        assert_eq!(state(), before);
    }
}
