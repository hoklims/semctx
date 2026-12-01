use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::{fs, io};

#[derive(Deserialize)]
pub struct IndexSnapshot {
    pub graph: Graph,
    pub evidence: Vec<Evidence>,
    pub claims: Vec<Claim>,
    pub metadata: BTreeMap<String, String>,
}

#[derive(Deserialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub file_path: Option<String>,
    pub bounded_context: Option<String>,
    pub exported: Option<bool>,
    pub tags: Vec<String>,
    pub evidence: Vec<Value>,
    pub metadata: Value,
}

#[derive(Deserialize)]
pub struct Edge {
    pub id: String,
    pub kind: String,
    pub from: String,
    pub to: String,
    pub evidence: Vec<Value>,
    pub metadata: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub id: String,
    pub file_path: String,
    pub start_line: Option<i64>,
    pub end_line: Option<i64>,
    pub source_kind: String,
    pub excerpt: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Claim {
    pub id: String,
    pub kind: String,
    pub statement: String,
    pub subject_node_ids: Vec<String>,
    pub evidence_ids: Vec<String>,
    pub authority: f64,
    pub freshness: f64,
    pub confidence: f64,
    pub verification_status: String,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub tags: Vec<String>,
}

fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "PRAGMA busy_timeout = 1000; PRAGMA journal_mode = WAL; PRAGMA foreign_keys = OFF;",
    )?;
    db.execute_batch(include_str!(concat!(env!("OUT_DIR"), "/schema.sql")))?;
    db.execute(
        "INSERT OR REPLACE INTO meta VALUES ('schema_version', ?1)",
        [env!("SEMCTX_SCHEMA_VERSION")],
    )?;
    Ok(())
}

fn replace_index(db: &mut Connection, snapshot: &IndexSnapshot) -> Result<(), Box<dyn Error>> {
    replace_index_with_commit_boundary(db, snapshot, || Ok(()))
}

fn replace_index_with_commit_boundary(
    db: &mut Connection,
    snapshot: &IndexSnapshot,
    before_commit: impl FnOnce() -> io::Result<()>,
) -> Result<(), Box<dyn Error>> {
    let tx = db.transaction()?;
    tx.execute_batch(
        "DELETE FROM nodes; DELETE FROM edges; DELETE FROM evidence; DELETE FROM claims;",
    )?;
    {
        let mut insert =
            tx.prepare("INSERT OR REPLACE INTO nodes VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")?;
        for node in &snapshot.graph.nodes {
            insert.execute(params![
                node.id,
                node.kind,
                node.name,
                node.file_path,
                node.bounded_context,
                node.exported,
                serde_json::to_string(&node.tags)?,
                serde_json::to_string(&node.evidence)?,
                serde_json::to_string(&node.metadata)?
            ])?;
        }
    }
    {
        let mut insert = tx.prepare("INSERT OR REPLACE INTO edges VALUES (?, ?, ?, ?, ?, ?)")?;
        for edge in &snapshot.graph.edges {
            insert.execute(params![
                edge.id,
                edge.kind,
                edge.from,
                edge.to,
                serde_json::to_string(&edge.evidence)?,
                serde_json::to_string(&edge.metadata)?
            ])?;
        }
    }
    {
        let mut insert = tx.prepare("INSERT OR REPLACE INTO evidence VALUES (?, ?, ?, ?, ?, ?)")?;
        for evidence in &snapshot.evidence {
            insert.execute(params![
                evidence.id,
                evidence.file_path,
                evidence.start_line,
                evidence.end_line,
                evidence.source_kind,
                evidence.excerpt
            ])?;
        }
    }
    {
        let mut insert = tx
            .prepare("INSERT OR REPLACE INTO claims VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")?;
        for claim in &snapshot.claims {
            insert.execute(params![
                claim.id,
                claim.kind,
                claim.statement,
                serde_json::to_string(&claim.subject_node_ids)?,
                serde_json::to_string(&claim.evidence_ids)?,
                claim.authority,
                claim.freshness,
                claim.confidence,
                claim.verification_status,
                claim.valid_from,
                claim.valid_until,
                serde_json::to_string(&claim.tags)?
            ])?;
        }
    }
    let counts = [
        ("node_count", snapshot.graph.nodes.len().to_string()),
        ("edge_count", snapshot.graph.edges.len().to_string()),
    ];
    {
        let mut set_meta = tx.prepare("INSERT OR REPLACE INTO meta VALUES (?, ?)")?;
        for (key, value) in counts {
            set_meta.execute(params![key, value])?;
        }
        for (key, value) in &snapshot.metadata {
            set_meta.execute(params![key, value])?;
        }
    }
    before_commit()?;
    tx.commit()?;
    Ok(())
}

pub fn write_fresh_index(
    destination: &Path,
    snapshot: &IndexSnapshot,
) -> Result<(), Box<dyn Error>> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let mut db = Connection::open(destination)?;
    initialize(&db)?;
    replace_index(&mut db, snapshot)?;
    finish(&db)?;
    db.close().map_err(|(_, error)| error)?;
    Ok(())
}

fn finish(db: &Connection) -> Result<(), Box<dyn Error>> {
    let busy: i64 = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy != 0 {
        return Err("SQLite checkpoint is busy".into());
    }
    let mode: String = db.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))?;
    if mode != "delete" {
        return Err("SQLite could not leave WAL mode".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::types::ValueRef;
    use serde_json::json;

    fn query(db: &Connection, sql: &str) -> rusqlite::Result<Vec<Value>> {
        let mut statement = db.prepare(sql)?;
        let names: Vec<_> = statement
            .column_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        statement
            .query_map([], |row| {
                let mut values = serde_json::Map::new();
                for (index, name) in names.iter().enumerate() {
                    let value = match row.get_ref(index)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(value) => json!(value),
                        ValueRef::Real(value) if value.fract() == 0.0 => json!(value as i64),
                        ValueRef::Real(value) => json!(value),
                        ValueRef::Text(value) => json!(String::from_utf8_lossy(value)),
                        ValueRef::Blob(_) => return Err(rusqlite::Error::InvalidQuery),
                    };
                    values.insert(name.clone(), value);
                }
                Ok(Value::Object(values))
            })?
            .collect()
    }

    fn visible_index(db: &Connection) -> rusqlite::Result<Value> {
        Ok(json!({
            "schema": query(db, "SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name")?,
            "meta": query(db, "SELECT key,value FROM meta ORDER BY key")?,
            "rows": {
                "nodes": query(db, "SELECT * FROM nodes ORDER BY id")?,
                "edges": query(db, "SELECT * FROM edges ORDER BY id")?,
                "evidence": query(db, "SELECT * FROM evidence ORDER BY id")?,
                "claims": query(db, "SELECT * FROM claims ORDER BY id")?,
            },
        }))
    }

    #[test]
    fn database_error_during_metadata_replacement_rolls_back_every_table()
    -> Result<(), Box<dyn Error>> {
        let snapshots = replacement_fixture()?;
        let mut db = Connection::open_in_memory()?;
        initialize(&db)?;
        replace_index(&mut db, &snapshots[0])?;
        let old_index = visible_index(&db)?;
        db.execute_batch(
            "CREATE TRIGGER reject_marker BEFORE INSERT ON meta
             WHEN NEW.key = 'marker' BEGIN SELECT RAISE(ABORT, 'rejected'); END;",
        )?;
        assert!(replace_index(&mut db, &snapshots[1]).is_err());
        db.execute("DROP TRIGGER reject_marker", [])?;
        assert_eq!(visible_index(&db)?, old_index);
        replace_index(&mut db, &snapshots[1])?;
        assert_ne!(visible_index(&db)?, old_index);
        Ok(())
    }
    fn replacement_fixture() -> Result<Vec<IndexSnapshot>, Box<dyn Error>> {
        Ok(serde_json::from_str(include_str!(
            "../tests/fixtures/replacement.stdin"
        ))?)
    }

    #[test]
    fn replays_recorded_bun_schema_and_persisted_facts() -> Result<(), Box<dyn Error>> {
        let cases = [
            (
                include_str!("../tests/fixtures/fresh.stdin"),
                include_str!("../tests/fixtures/fresh.stdout"),
            ),
            (
                include_str!("../tests/fixtures/replacement.stdin"),
                include_str!("../tests/fixtures/replacement.stdout"),
            ),
            (
                include_str!("../tests/fixtures/empty.stdin"),
                include_str!("../tests/fixtures/empty.stdout"),
            ),
        ];
        for (input, recording) in cases {
            let snapshots: Vec<IndexSnapshot> = serde_json::from_str(input)?;
            let directory = tempfile::tempdir()?;
            let database = directory.path().join("index.db");
            if snapshots.len() == 1 {
                write_fresh_index(&database, &snapshots[0])?;
            } else {
                let mut connection = Connection::open(&database)?;
                initialize(&connection)?;
                for snapshot in &snapshots {
                    replace_index(&mut connection, snapshot)?;
                }
                finish(&connection)?;
            }
            assert!(!directory.path().join("index.db-wal").exists());
            assert!(!directory.path().join("index.db-shm").exists());
            let read =
                Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let actual = format!("{}\n", visible_index(&read)?);
            assert_eq!(actual, recording);
        }
        Ok(())
    }

    #[test]
    fn refuses_existing_destination_without_changing_it() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("index.db");
        fs::write(&database, b"old bytes")?;
        let snapshots = replacement_fixture()?;
        let error = write_fresh_index(&database, &snapshots[0])
            .expect_err("writer must refuse an existing destination");
        assert_eq!(
            error.downcast_ref::<io::Error>().map(io::Error::kind),
            Some(io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read(&database)?, b"old bytes");
        Ok(())
    }

    #[test]
    fn writer_process_for_crash_test() -> Result<(), Box<dyn Error>> {
        let Some(database) = std::env::var_os("SEMCTX_CRASH_FIXTURE_DB") else {
            return Ok(());
        };
        let marker = std::env::var_os("SEMCTX_CRASH_FIXTURE_MARKER").ok_or("missing marker")?;
        let snapshots = replacement_fixture()?;
        let mut db = Connection::open(database)?;
        let stop = || {
            fs::write(&marker, "ready")?;
            std::thread::park();
            Err(io::Error::other("writer resumed"))
        };
        if std::env::var("SEMCTX_CRASH_FIXTURE_PHASE")? == "before" {
            return replace_index_with_commit_boundary(&mut db, &snapshots[1], stop);
        }
        replace_index(&mut db, &snapshots[1])?;
        stop()?;
        Ok(())
    }

    #[test]
    fn abrupt_writer_death_publishes_all_or_none_of_a_generation() -> Result<(), Box<dyn Error>> {
        let snapshots = replacement_fixture()?;
        for phase in ["before", "after"] {
            let directory = tempfile::tempdir()?;
            let database = directory.path().join("index.db");
            let marker = directory.path().join("ready");
            let mut initial = Connection::open(&database)?;
            initialize(&initial)?;
            replace_index(&mut initial, &snapshots[0])?;
            let before = visible_index(&initial)?;
            let mut expected = Connection::open_in_memory()?;
            initialize(&expected)?;
            replace_index(&mut expected, &snapshots[0])?;
            replace_index(&mut expected, &snapshots[1])?;
            let after = visible_index(&expected)?;
            let mut child = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "tests::writer_process_for_crash_test"])
                .env("SEMCTX_CRASH_FIXTURE_DB", &database)
                .env("SEMCTX_CRASH_FIXTURE_MARKER", &marker)
                .env("SEMCTX_CRASH_FIXTURE_PHASE", phase)
                .spawn()?;
            let started = std::time::Instant::now();
            let reached_boundary = loop {
                if marker.exists() {
                    break true;
                }
                if child.try_wait()?.is_some() || started.elapsed().as_secs() >= 5 {
                    break false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            let _ = child.kill();
            let status = child.wait()?;
            assert!(
                reached_boundary,
                "writer did not reach the {phase} commit boundary"
            );
            assert!(!status.success());
            let recovered = visible_index(&initial)?;
            assert_eq!(recovered, if phase == "before" { before } else { after });
        }
        Ok(())
    }
}
