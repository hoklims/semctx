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
