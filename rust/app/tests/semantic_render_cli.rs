#![cfg(all(any(unix, windows), feature = "native-only"))]

use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[test]
fn semantic_render_orders_fields_and_uses_the_working_change_without_writes() {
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
    let state = || {
        let counts = ["", ".semctx", ".semctx/semantic", ".semctx/working"]
            .map(|relative| fs::read_dir(root.join(relative)).unwrap().count());
        (
            fs::read(&source).unwrap(),
            fs::read(&working).unwrap(),
            counts,
        )
    };
    let run = |args: &[&str], code, stderr: &str| {
        let before = state();
        let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(root)
            .env("NO_COLOR", "1")
            .env("PATH", "")
            .args(["semantic", "render"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(actual.stderr, stderr.as_bytes(), "{args:?}");
        assert_eq!(state(), before);
        String::from_utf8(actual.stdout).unwrap()
    };
    assert_eq!(
        run(&["goal.account"], 0, ""),
        "◇ goal.account  [declared]\n  statement: Keep balances auditable\n  → serves goal.a\n  → serves goal.z\n  ↳ link file:ledger.sql\n  # a, z\n"
    );
    assert_eq!(
        run(&["goal.account", "--notation=ascii"], 0, ""),
        "[goal] goal.account (declared)\n  statement: Keep balances auditable\n  -> serves goal.a\n  -> serves goal.z\n  -> link file:ledger.sql\n  # a, z\n"
    );
    assert_eq!(
        run(&["change.account", "--notation", "ascii"], 0, ""),
        "[change] change.account (active)\n  statement: Working revision\n  -> serves goal.account\n  ? unknown.limit\n  -> link file:ledger.sql\n  # active\n"
    );
    assert_eq!(
        run(&["change.account", "--notation=unknown"], 0, ""),
        "Δ change.account  [active]\n  statement: Working revision\n  → serves goal.account\n  ? unknown.limit\n  ↳ link file:ledger.sql\n  # active\n"
    );
    assert!(
        run(
            &["missing", "--notation", "ascii"],
            1,
            "ERROR no semantic node or change with id \"missing\"\n"
        )
        .is_empty()
    );
    assert!(run(&[], 1,
        "ERROR [INVALID_TASK_INPUT] usage: semctx semantic render <semantic-id> --notation symbols|ascii\n").is_empty());
    fs::write(&working, "# no active contract\n").unwrap();
    let invalid: serde_json::Value = serde_json::from_str(&run(
        &["goal.account", "--root", "."],
        1,
        "ERROR [CONFIG_INVALID] active-change pointer is malformed\n",
    ))
    .unwrap();
    assert_eq!(
        invalid,
        json!({
            "path":PathBuf::from(".semctx").join("working").join("active-change.sem"),
            "state":"invalid","diagnostics":[]
        })
    );
}
