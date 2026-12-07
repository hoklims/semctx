#![cfg(all(any(unix, windows), feature = "native-only"))]

use serde_json::json;
use std::fs;
use std::process::Command;

#[test]
fn semantic_format_reports_canonical_changes_and_refuses_invalid_sources_without_writes() {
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
    let state = || {
        (
            [&source, &canonical, &guidance, &working].map(|p| fs::read(p).unwrap()),
            ["", ".semctx", ".semctx/semantic", ".semctx/working"]
                .map(|p| fs::read_dir(root.join(p)).unwrap().count()),
        )
    };
    let run = |args: &[&str], code, stderr: &str| {
        let before = state();
        let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(root)
            .env("NO_COLOR", "1")
            .env("PATH", "")
            .args(["semantic", "format"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(actual.stderr, stderr.as_bytes(), "{args:?}");
        assert_eq!(state(), before);
        actual.stdout
    };
    let report: serde_json::Value =
        serde_json::from_slice(&run(&["--json", "--check"], 0, "")).unwrap();
    assert_eq!(
        report,
        json!({"write":false,"outcomes":[
            {"file":".semctx/semantic/another.sem","changed":false,"skipped":false},
            {"file":".semctx/semantic/guide.sem","changed":false,"skipped":true},
            {"file":".semctx/semantic/motivation.sem","changed":true,"skipped":false}
        ]})
    );
    assert_eq!(run(&[], 0, ""), b"\nsemantic format \xe2\x80\x94 preview (pass --write to apply)\n  ok       .semctx/semantic/another.sem\n  skip     .semctx/semantic/guide.sem\n  would fmt .semctx/semantic/motivation.sem\n\n1 file(s) would change. Canonical form omits comments; comment-only files are left as-is.\n");
    fs::write(
        &source,
        "goal goal.sample\n  statement: Keep balances auditable\n  status: declared\n  provenance: author\n  implements: goal.b\n  serves: goal.a\n  serves: goal.z\n  link: file:ledger.sql\n  tag: a\n  tag: z\n\nchange change.sample\n  statement: Exercise the goal\n  status: active\n  provenance: author\n  unknown: unknown.sample\n",
    )
    .unwrap();
    let report: serde_json::Value =
        serde_json::from_slice(&run(&["--json", "--root", root.to_str().unwrap()], 0, "")).unwrap();
    assert_eq!(
        report,
        json!({"write":false,"outcomes":[
            {"file":".semctx/semantic/another.sem","changed":false,"skipped":false},
            {"file":".semctx/semantic/guide.sem","changed":false,"skipped":true},
            {"file":".semctx/semantic/motivation.sem","changed":false,"skipped":false}
        ]})
    );
    assert_eq!(run(&[], 0, ""), b"\nsemantic format \xe2\x80\x94 preview (pass --write to apply)\n  ok       .semctx/semantic/another.sem\n  skip     .semctx/semantic/guide.sem\n  ok       .semctx/semantic/motivation.sem\n\nOK already canonical\n");
    fs::write(&source, "frobnicate goal.sample\n").unwrap();
    let invalid: serde_json::Value = serde_json::from_slice(&run(
        &["--json"],
        1,
        "ERROR [CONFIG_INVALID] semantic source contains errors and cannot be formatted\n",
    ))
    .unwrap();
    assert_eq!(
        invalid,
        json!({"invalid":[{
            "file":".semctx/semantic/motivation.sem",
            "diagnostic":{"file":".semctx/semantic/motivation.sem","line":1,"column":1,"severity":"error",
                "message":"unknown block kind \"frobnicate\" (expected one of goal, invariant, decision, assumption, unknown, change, evidence)"}
        }]})
    );

    for unsupported in [
        "relation relation.sample\n",
        "goal goal.sample\n  statement: Invalid link\n  link: file:\n",
    ] {
        fs::write(&source, unsupported).unwrap();
        assert!(
            run(
                &["--json"],
                2,
                "semctx: command or repository outside native preview scope\n"
            )
            .is_empty(),
            "{unsupported}"
        );
    }
}
