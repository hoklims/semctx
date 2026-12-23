#![cfg(all(feature = "native-only", any(unix, windows)))]

use std::fs;
use std::io;
use std::process::Command;

use serde_json::{Value, json};

#[test]
fn initialized_unindexed_inspection_creates_only_a_pristine_database()
-> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let root = directory.path().canonicalize()?;
    let workspace = root.join(".semctx");
    let authored = workspace.join("semantic");
    let database = workspace.join("semctx.db");
    fs::create_dir_all(&authored)?;
    let config = include_str!(
        "../../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
    );
    fs::write(workspace.join("config.json"), config)?;
    let model =
        "goal goal.account\n  statement: Keep account identity stable\n  link: file:schema.sql\n";
    fs::write(authored.join("model.sem"), model)?;
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .output()?;
    assert!(git.status.success(), "{git:?}");
    let inspect = || -> io::Result<_> {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["semantic", "inspect", "goal.account", "--json"])
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .output()
    };
    fs::write(workspace.join("semctx.db-wal"), b"incumbent")?;
    let refused = inspect()?;
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert!(!database.exists());
    assert_eq!(fs::read(workspace.join("semctx.db-wal"))?, b"incumbent");
    fs::remove_file(workspace.join("semctx.db-wal"))?;

    let first = inspect()?;
    assert!(first.status.success(), "{first:?}");
    assert!(first.stderr.is_empty());
    let report: Value = serde_json::from_slice(&first.stdout)?;
    assert_eq!(
        report,
        json!({
            "id":"goal.account","found":true,
            "node":{
                "id":"goal.account","kind":"goal","statement":"Keep account identity stable",
                "status":"declared","provenance":"author",
                "sourceRefs":[{"file":".semctx/semantic/model.sem","line":1}],
                "repositoryLinks":[{"kind":"file","ref":"schema.sql"}],"relations":[],"tags":[]
            },
            "incoming":[],"linkResolutions":[]
        })
    );
    assert!(matches!(
        semctx_index_snapshot::check_checkpointed_index_ready(&root),
        Err(semctx_index_snapshot::ReadinessError::RepoNotIndexed)
    ));
    assert_eq!(fs::read_dir(&workspace)?.count(), 3);
    assert_eq!(fs::read_to_string(workspace.join("config.json"))?, config);
    assert_eq!(fs::read_to_string(authored.join("model.sem"))?, model);
    let bytes = fs::read(&database)?;

    let existing = inspect()?;
    assert!(!existing.status.success());
    assert!(existing.stdout.is_empty());
    assert_eq!(fs::read(database)?, bytes);
    Ok(())
}
