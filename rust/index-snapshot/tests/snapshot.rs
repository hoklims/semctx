use std::fs;

use rusqlite::Connection;
use semctx_index_snapshot::{ReadinessError, read_checkpointed_index_health_snapshot};

#[test]
fn reads_one_checkpointed_snapshot_without_modifying_index_files() {
    let repository = tempfile::tempdir().unwrap();
    let workspace = repository.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("config.json"), "{}\n").unwrap();
    let database = workspace.join("semctx.db");
    Connection::open(&database)
        .unwrap()
        .execute_batch(
            "CREATE TABLE nodes (id TEXT PRIMARY KEY, metadata TEXT);
             INSERT INTO nodes VALUES ('b', '{}'), ('a', NULL);
             CREATE TABLE edges (id TEXT PRIMARY KEY);
             CREATE TABLE evidence (id TEXT PRIMARY KEY);
             CREATE TABLE claims (id TEXT PRIMARY KEY);
             CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO meta VALUES ('plane_a_index_snapshot_v1', 'broken json');
             INSERT INTO meta VALUES ('plane_a_unresolved_reference_index_v1', '');
             INSERT INTO meta VALUES ('control_observed_hunks_v1', 'observed');
             INSERT INTO meta VALUES ('control_attestation_index_v1', 'attestation');
             INSERT INTO meta VALUES ('schema_version', '10');",
        )
        .unwrap();

    let before = fs::read(&database).unwrap();
    let snapshot = read_checkpointed_index_health_snapshot(repository.path()).unwrap();
    assert_eq!(snapshot.nodes[0]["id"], "a");
    assert_eq!(snapshot.nodes[0]["metadata"], serde_json::Value::Null);
    assert_eq!(snapshot.nodes[1]["id"], "b");
    assert_eq!(
        snapshot.plane_a_index_snapshot.as_deref(),
        Some("broken json")
    );
    assert_eq!(snapshot.control_index_snapshot, None);
    assert_eq!(snapshot.unresolved_reference_index.as_deref(), Some(""));
    assert_eq!(snapshot.observed_hunk_index.as_deref(), Some("observed"));
    assert_eq!(snapshot.attestation_index.as_deref(), Some("attestation"));
    assert_eq!(snapshot.schema_version.as_deref(), Some("10"));
    assert_eq!(fs::read(&database).unwrap(), before);
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 2);

    let writer = Connection::open(&database).unwrap();
    writer.execute_batch("DROP TABLE claims").unwrap();
    assert!(matches!(
        read_checkpointed_index_health_snapshot(repository.path()),
        Err(ReadinessError::Sqlite(_))
    ));
}
