use std::fs;

use rusqlite::Connection;
use semctx_index_snapshot::{ReadinessError, read_checkpointed_index_health_snapshot};

#[test]
fn reads_checkpointed_index_without_touching_the_database() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path().join("space # % é");
    let workspace = root.join(".semctx");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("config.json"), "{}").unwrap();
    let path = workspace.join("semctx.db");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch("CREATE TABLE nodes (id TEXT); INSERT INTO nodes VALUES ('mod:test'); CREATE TABLE edges (id TEXT); CREATE TABLE evidence (id TEXT); CREATE TABLE claims (id TEXT); CREATE TABLE meta (key TEXT, value TEXT); INSERT INTO meta VALUES ('plane_a_index_snapshot_v1', '10');")
        .unwrap();
    writer.close().unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(
        read_checkpointed_index_health_snapshot(&root)
            .unwrap()
            .plane_a_index_snapshot,
        Some("10".into())
    );
    assert_eq!(
        read_checkpointed_index_health_snapshot(&root)
            .unwrap()
            .control_index_snapshot,
        None
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 2);
    fs::write(workspace.join("semctx.db-wal"), b"busy").unwrap();
    assert!(matches!(
        read_checkpointed_index_health_snapshot(&root),
        Err(ReadinessError::ActiveSidecars)
    ));
    assert_eq!(fs::read(workspace.join("semctx.db-wal")).unwrap(), b"busy");
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn refuses_dangling_sidecar_without_following_it() {
    let repo = tempfile::tempdir().unwrap();
    let workspace = repo.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("config.json"), "{}").unwrap();
    fs::write(workspace.join("semctx.db"), "invalid db").unwrap();
    let sidecar = workspace.join("semctx.db-shm");
    std::os::unix::fs::symlink("missing", &sidecar).unwrap();
    assert!(matches!(
        read_checkpointed_index_health_snapshot(repo.path()),
        Err(ReadinessError::ConfigInvalid)
    ));
    assert_eq!(
        fs::read_link(sidecar).unwrap(),
        std::path::Path::new("missing")
    );
}

#[test]
fn refuses_a_real_uncheckpointed_wal_without_mutating_index_files() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("config.json"), "{}").unwrap();
    let database = workspace.join("semctx.db");
    let writer = Connection::open(&database).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE nodes (id TEXT); INSERT INTO nodes VALUES ('mod:test');
             CREATE TABLE meta (key TEXT, value TEXT);
             INSERT INTO meta VALUES ('schema_version', '10');",
        )
        .unwrap();
    let wal = workspace.join("semctx.db-wal");
    let database_before = fs::read(&database).unwrap();
    let wal_before = fs::read(&wal).unwrap();
    assert!(!wal_before.is_empty());
    assert!(matches!(
        read_checkpointed_index_health_snapshot(root.path()),
        Err(ReadinessError::ActiveSidecars)
    ));
    assert_eq!(fs::read(&database).unwrap(), database_before);
    assert_eq!(fs::read(&wal).unwrap(), wal_before);
}

#[test]
fn refuses_a_live_rollback_journal_without_recovering_or_serving_the_database() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("config.json"), "{}").unwrap();
    let database = workspace.join("semctx.db");
    let writer = Connection::open(&database).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode = DELETE;
             CREATE TABLE nodes (id TEXT);
             CREATE TABLE edges (id TEXT);
             CREATE TABLE evidence (id TEXT);
             CREATE TABLE claims (id TEXT);
             CREATE TABLE meta (key TEXT, value TEXT);
             INSERT INTO nodes VALUES ('mod:checkpointed');
             BEGIN IMMEDIATE;
             UPDATE nodes SET id = 'mod:uncommitted';",
        )
        .unwrap();
    let journal = workspace.join("semctx.db-journal");
    let database_before = fs::read(&database).unwrap();
    let journal_before = fs::read(&journal).unwrap();
    assert!(!journal_before.is_empty());
    assert!(matches!(
        read_checkpointed_index_health_snapshot(root.path()),
        Err(ReadinessError::ActiveSidecars)
    ));
    assert_eq!(fs::read(&database).unwrap(), database_before);
    assert_eq!(fs::read(&journal).unwrap(), journal_before);
    writer.execute_batch("ROLLBACK;").unwrap();
    assert!(!journal.exists());
    let committed = read_checkpointed_index_health_snapshot(root.path()).unwrap();
    assert_eq!(committed.nodes[0]["id"], "mod:checkpointed");
}
