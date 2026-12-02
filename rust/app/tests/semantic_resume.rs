#![cfg(all(feature = "native-only", any(unix, windows)))]

use std::fs;
use std::process::Command;

const CAPSULE: &str = r#"{
  "version": 1,
  "createdAt": "2026-03-04T05:06:07.000Z",
  "touchedInvariants": [
    "inv:account"
  ],
  "proofsObtained": [],
  "pendingProofs": [
    "ev:schema"
  ],
  "activeAssumptions": [],
  "exploredLinks": [],
  "openUnknowns": [],
  "nextValidations": [
    "obtain proof: ev:schema"
  ],
  "activeChangeId": "chg:account",
  "changeLifecycle": "draft",
  "statement": "Review account table",
  "note": "Local detail"
}
"#;

#[test]
fn persisted_handoff_resume_reads_json_and_markdown_without_writes() -> std::io::Result<()> {
    let workspace = tempfile::tempdir()?;
    let working = workspace.path().join(".semctx/working");
    fs::create_dir_all(&working)?;
    let handoff = working.join("handoff.json");
    fs::write(&handoff, CAPSULE)?;
    fs::write(working.join("handoff.md"), "older rendering")?;

    for _ in 0..2 {
        let run = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_semctx"))
                .current_dir(workspace.path())
                .args(["semantic", "resume"])
                .args(args)
                .env_clear()
                .output()
        };
        let json = run(&["--json"])?;
        assert!(json.status.success(), "{:?}", json.stderr);
        assert!(json.stderr.is_empty());
        assert_eq!(json.stdout, CAPSULE.as_bytes());
        let markdown = run(&[])?;
        assert!(markdown.status.success(), "{:?}", markdown.stderr);
        assert!(markdown.stderr.is_empty());
        assert_eq!(
            markdown.stdout,
            b"# semctx handoff capsule\n\n- created: 2026-03-04T05:06:07.000Z\n- active change: **chg:account** [draft]\n- statement: Review account table\n\n## Invariants to preserve\n- inv:account\n\n## Proofs obtained\n- (none)\n\n## Pending proofs\n- ev:schema\n\n## Open unknowns\n- (none)\n\n## Active assumptions\n- (none)\n\n## Explored links\n- (none)\n\n## Next validations\n- obtain proof: ev:schema\n\n## Note\n- Local detail\n\n"
        );
        assert_eq!(fs::read(&handoff)?, CAPSULE.as_bytes());
        assert_eq!(fs::read(working.join("handoff.md"))?, b"older rendering");
    }
    Ok(())
}

#[test]
fn active_pointer_reconstructs_handoff_without_publishing_it() -> std::io::Result<()> {
    let workspace = tempfile::tempdir()?;
    let working = workspace.path().join(".semctx/working");
    let semantic = workspace.path().join(".semctx/semantic");
    fs::create_dir_all(&working)?;
    fs::create_dir(&semantic)?;
    let pointer = "change change.account\n  statement: Review SQL account table\n  status: active\n  requires: ev.account.missing\n  requires: ev.account.tested\n  preserves: inv.account\n  file: 001_initial.sql\n";
    fs::write(working.join("active-change.sem"), pointer)?;
    fs::write(
        semantic.join("evidence.sem"),
        "evidence ev.account.tested\n  statement: Test passed\n  status: tested\n",
    )?;
    let result = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(workspace.path())
        .args(["semantic", "resume", "--json"])
        .env_clear()
        .output()?;
    assert!(result.status.success(), "{:?}", result.stderr);
    assert!(result.stderr.is_empty());
    let report: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(report["activeChangeId"], "change.account");
    assert_eq!(report["changeLifecycle"], "active");
    assert_eq!(
        report["proofsObtained"],
        serde_json::json!(["ev.account.tested"])
    );
    assert_eq!(
        report["pendingProofs"],
        serde_json::json!(["ev.account.missing"])
    );
    assert_eq!(
        report["touchedInvariants"],
        serde_json::json!(["inv.account"])
    );
    assert_eq!(
        report["exploredLinks"],
        serde_json::json!(["file:001_initial.sql"])
    );
    assert!(!working.join("handoff.json").exists());
    assert!(!working.join("handoff.md").exists());
    assert_eq!(
        fs::read_to_string(working.join("active-change.sem"))?,
        pointer
    );
    Ok(())
}

#[test]
fn absent_handoff_and_active_change_warn_without_creating_workspace() -> std::io::Result<()> {
    let workspace = tempfile::tempdir()?;
    for options in [vec![], vec!["--json"]] {
        let run = || {
            Command::new(env!("CARGO_BIN_EXE_semctx"))
                .current_dir(workspace.path())
                .args(["semantic", "resume"])
                .args(&options)
                .env_clear()
                .output()
        };
        let empty = run()?;
        assert!(empty.status.success());
        assert!(empty.stdout.is_empty());
        assert_eq!(
            empty.stderr,
            b"WARN no handoff on record and no active change; nothing to resume\n"
        );
        assert!(!workspace.path().join(".semctx").exists());
    }
    let working = workspace.path().join(".semctx/working");
    fs::create_dir_all(&working)?;
    fs::write(working.join("active-change.sem"), "invalid pointer")?;
    let malformed = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(workspace.path())
        .args(["semantic", "resume", "--json"])
        .env_clear()
        .output()?;
    assert!(!malformed.status.success());
    assert!(malformed.stdout.is_empty());
    assert!(!malformed.stderr.starts_with(b"WARN"));
    assert!(!working.join("handoff.json").exists());
    assert!(!working.join("handoff.md").exists());
    Ok(())
}
