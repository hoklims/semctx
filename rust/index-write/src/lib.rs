#[cfg(all(unix, feature = "anchored-first"))]
mod anchored_first;
#[cfg(all(unix, feature = "anchored-first"))]
pub use anchored_first::FirstIndexWorkspace;
#[cfg(all(windows, feature = "anchored-first"))]
mod windows_first;
#[cfg(all(windows, feature = "anchored-first"))]
pub use windows_first::FirstIndexWorkspace;

#[cfg(all(any(unix, windows), feature = "anchored-first"))]
fn checkpointed_first_index(
    snapshot: Option<&IndexSnapshot>,
    write: impl FnOnce(&[u8]) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let mut database = Connection::open_in_memory()?;
    initialize(&database)?;
    if let Some(snapshot) = snapshot {
        replace_index(&mut database, snapshot)?;
    }
    let bytes = database.serialize(rusqlite::MAIN_DB)?;
    if bytes.get(18..20) != Some(&[1, 1]) {
        return Err("serialized SQLite index is not checkpointed".into());
    }
    write(&bytes)
}
mod context;
pub use context::{
    ContextPackInputs, capture_context_pack_inputs, read_checkpointed_task_frame,
    save_index_context_pack,
};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params, types::ValueRef};
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::{fs, io};

pub const SCHEMA_VERSION: &str = env!("SEMCTX_SCHEMA_VERSION");
const SCHEMA_SQL: &str = include_str!(concat!(env!("OUT_DIR"), "/schema.sql"));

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
    db.execute_batch(SCHEMA_SQL)?;
    db.execute(
        "INSERT OR REPLACE INTO meta VALUES ('schema_version', ?1)",
        [SCHEMA_VERSION],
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
    write_rows(&tx, snapshot)?;
    before_commit()?;
    tx.commit()?;
    Ok(())
}

fn write_rows(tx: &Transaction<'_>, snapshot: &IndexSnapshot) -> Result<(), Box<dyn Error>> {
    // Navigation and ordinary control identities are mutually exclusive.
    // Retire the navigation marker in the same transaction as the new seal.
    let ordinary = snapshot.metadata.contains_key("control_index_snapshot_v1");
    if snapshot.metadata.contains_key("native_partial_index_v1")
        && (ordinary
            || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM meta WHERE key='control_index_snapshot_v1')",
                [],
                |row| row.get::<_, bool>(0),
            )?)
    {
        return Err(
            io::Error::other("partial index conflicts with ordinary control metadata").into(),
        );
    }
    if ordinary {
        tx.execute("DELETE FROM meta WHERE key='native_partial_index_v1'", [])?;
    }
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
    Ok(())
}

pub fn write_initial_index(
    destination: &Path,
    snapshot: &IndexSnapshot,
) -> Result<(), Box<dyn Error>> {
    let (parent, name) = quiet_index_path(destination)?;
    match fs::symlink_metadata(destination) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            publish_new_index(destination, parent, name, Some(snapshot))
        }
        Err(error) => Err(error.into()),
        Ok(metadata) if metadata.is_file() => {
            write_into_pristine_index(&parent.canonicalize()?.join(name), snapshot)
        }
        Ok(_) => Err(io::Error::other("index must be an ordinary file").into()),
    }
}

pub fn initialize_pristine_index(destination: &Path) -> Result<(), Box<dyn Error>> {
    let (parent, name) = quiet_index_path(destination)?;
    publish_new_index(destination, parent, name, None)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GenerationFingerprint([u8; 32]);

pub struct IndexGeneration {
    path: PathBuf,
    metadata: BTreeMap<String, String>,
    fingerprint: GenerationFingerprint,
}

impl IndexGeneration {
    pub fn metadata(&self) -> &BTreeMap<String, String> {
        &self.metadata
    }

    pub fn raw_repository_rows(&self) -> io::Result<IndexRows> {
        let path = existing_index_path(&self.path)?;
        if path != self.path {
            return Err(io::Error::other(
                "index generation path changed before reading rows",
            ));
        }
        let mut db = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(io::Error::other)?;
        let tx = db.transaction().map_err(io::Error::other)?;
        require_checkpointed_schema(&tx).map_err(|error| io::Error::other(error.to_string()))?;
        let (fingerprint, rows) =
            stream_generation_rows(&tx).map_err(|error| io::Error::other(error.to_string()))?;
        if fingerprint != self.fingerprint {
            return Err(io::Error::other(
                "index generation changed before reading rows",
            ));
        }
        Ok(rows)
    }
}

pub fn read_checkpointed_generation(
    db: &Connection,
) -> Result<(BTreeMap<String, String>, IndexRows), Box<dyn Error>> {
    let tx = db.unchecked_transaction()?;
    require_checkpointed_schema(&tx)?;
    let (metadata, _fingerprint, rows, has_nodes) = stream_generation(&tx, true, true)?;
    if !has_nodes {
        return Err(io::Error::other("index has no published generation").into());
    }
    Ok((metadata, rows.expect("requested projected rows")))
}

#[cfg(unix)]
pub fn read_checkpointed_generation_for_replace(
    db: &Connection,
) -> Result<IndexGeneration, Box<dyn Error>> {
    let path = db.path().ok_or("missing checkpointed index path")?;
    let path = existing_index_path(Path::new(path))?;
    let tx = db.unchecked_transaction()?;
    require_checkpointed_schema(&tx)?;
    let (metadata, fingerprint) = capture_generation_header(&tx)?;
    Ok(IndexGeneration {
        path,
        metadata,
        fingerprint,
    })
}

pub fn capture_index_generation(destination: &Path) -> Result<IndexGeneration, Box<dyn Error>> {
    capture_index_generation_snapshot(destination, false)?
        .ok_or_else(|| io::Error::other("index generation was unavailable").into())
}

pub fn capture_store_generation(destination: &Path) -> Result<IndexGeneration, Box<dyn Error>> {
    let path = existing_index_path(destination)?;
    let mut db = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let tx = db.transaction()?;
    require_checkpointed_schema(&tx)?;
    let (metadata, fingerprint, _, _) = stream_generation(&tx, true, false)?;
    Ok(IndexGeneration {
        path,
        metadata,
        fingerprint,
    })
}

pub fn capture_nonempty_index_generation(
    destination: &Path,
) -> Result<Option<IndexGeneration>, Box<dyn Error>> {
    capture_index_generation_snapshot(destination, true)
}

fn capture_index_generation_snapshot(
    destination: &Path,
    require_nodes: bool,
) -> Result<Option<IndexGeneration>, Box<dyn Error>> {
    let path = existing_index_path(destination)?;
    let mut db = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let tx = db.transaction()?;
    if require_nodes
        && !tx
            .query_row::<bool, _, _>("SELECT EXISTS(SELECT 1 FROM nodes)", [], |row| row.get(0))?
    {
        return Ok(None);
    }
    require_checkpointed_schema(&tx)?;
    let (metadata, fingerprint) = capture_generation_header(&tx)?;
    Ok(Some(IndexGeneration {
        path,
        metadata,
        fingerprint,
    }))
}

pub fn replace_index_generation(
    destination: &Path,
    expected: &IndexGeneration,
    replacement: &IndexSnapshot,
) -> Result<(), Box<dyn Error>> {
    change_index_generation_if(destination, expected, Some(replacement), || Ok(()))
}

fn change_index_generation_if(
    destination: &Path,
    expected: &IndexGeneration,
    replacement: Option<&IndexSnapshot>,
    before_commit: impl FnOnce() -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let path = existing_index_path(destination)?;
    if path != expected.path {
        return Err(io::Error::other("expected generation belongs to another index").into());
    }
    if replacement.is_some_and(|replacement| {
        replacement
            .metadata
            .contains_key("control_attestation_index_v1")
            || replacement.metadata.contains_key("schema_version")
    }) {
        return Err(io::Error::other(
            "index replacement cannot overwrite attestations or schema metadata",
        )
        .into());
    }
    let mut db = open_index_writer(&path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_checkpointed_schema(&tx)?;
    if generation_fingerprint_including_empty(&tx)? != expected.fingerprint {
        return Err(io::Error::other("index generation changed before replacement").into());
    }
    match replacement {
        Some(replacement) => write_rows(&tx, replacement)?,
        None => {
            tx.execute(
                "INSERT OR REPLACE INTO meta VALUES ('qualified_analysis_build_v1', 'incomplete')",
                [],
            )?;
        }
    }
    before_commit()?;
    tx.commit()?;
    Ok(())
}

pub fn save_index_task_frame(
    destination: &Path,
    expected: &IndexGeneration,
    frame: &Value,
) -> Result<(), Box<dyn Error>> {
    let id = frame["id"].as_str().ok_or("task frame identity absent")?;
    let raw_task = frame["rawTask"].as_str().ok_or("task frame text absent")?;
    let created_at = frame["createdAt"]
        .as_str()
        .ok_or("task frame timestamp absent")?;
    let payload = serde_json::to_string(frame)?;
    let path = existing_index_path(destination)?;
    if path != expected.path {
        return Err(io::Error::other("expected generation belongs to another index").into());
    }
    let mut db = open_index_writer(&path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_checkpointed_schema(&tx)?;
    if generation_fingerprint(&tx)? != expected.fingerprint {
        return Err(io::Error::other("index generation changed before saving task frame").into());
    }
    tx.execute(
        "INSERT OR REPLACE INTO task_frames (id, raw_task, payload, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![id, raw_task, payload, created_at],
    )?;
    tx.commit()?;
    Ok(())
}

pub struct IndexRows {
    pub nodes: Vec<Map<String, Value>>,
    pub edges: Vec<Map<String, Value>>,
    pub evidence: Vec<Map<String, Value>>,
    pub claims: Vec<Map<String, Value>>,
}

fn existing_index_path(destination: &Path) -> io::Result<PathBuf> {
    let (parent, name) = quiet_index_path(destination)?;
    if !fs::symlink_metadata(destination)?.is_file() {
        return Err(io::Error::other("index must be an ordinary file"));
    }
    Ok(parent.canonicalize()?.join(name))
}

fn capture_generation_header(
    db: &Connection,
) -> Result<(BTreeMap<String, String>, GenerationFingerprint), Box<dyn Error>> {
    let (metadata, fingerprint, _, has_nodes) = stream_generation(db, true, false)?;
    if !has_nodes {
        return Err(io::Error::other("index has no published generation").into());
    }
    Ok((metadata, fingerprint))
}

fn generation_fingerprint(db: &Connection) -> Result<GenerationFingerprint, Box<dyn Error>> {
    let (_, fingerprint, _, has_nodes) = stream_generation(db, false, false)?;
    if !has_nodes {
        return Err(io::Error::other("index has no published generation").into());
    }
    Ok(fingerprint)
}

fn generation_fingerprint_including_empty(
    db: &Connection,
) -> Result<GenerationFingerprint, Box<dyn Error>> {
    let (_, fingerprint, _, _) = stream_generation(db, false, false)?;
    Ok(fingerprint)
}

fn stream_generation_rows(
    db: &Connection,
) -> Result<(GenerationFingerprint, IndexRows), Box<dyn Error>> {
    let (_, fingerprint, rows, _) = stream_generation(db, false, true)?;
    Ok((fingerprint, rows.expect("requested projected rows")))
}

fn hash_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hash_value_ref(hasher: &mut Sha256, value: ValueRef<'_>) {
    match value {
        ValueRef::Null => hasher.update([0u8]),
        ValueRef::Integer(number) => {
            hasher.update([1u8]);
            hasher.update(number.to_le_bytes());
        }
        ValueRef::Real(number) => {
            hasher.update([2u8]);
            hasher.update(number.to_bits().to_le_bytes());
        }
        ValueRef::Text(bytes) => {
            hasher.update([3u8]);
            hash_bytes(hasher, bytes);
        }
        ValueRef::Blob(bytes) => {
            hasher.update([4u8]);
            hash_bytes(hasher, bytes);
        }
    }
}

fn project_cell(cell: ValueRef<'_>) -> io::Result<Value> {
    match cell {
        ValueRef::Null => Ok(Value::Null),
        ValueRef::Integer(value) => Ok(Value::from(value)),
        ValueRef::Real(value) if value.is_finite() => Ok(Value::from(value)),
        ValueRef::Text(bytes) => {
            let text = std::str::from_utf8(bytes)
                .map_err(|_| io::Error::other("unsupported indexed row value"))?;
            Ok(Value::from(text))
        }
        _ => Err(io::Error::other("unsupported indexed row value")),
    }
}

fn stream_meta(
    db: &Connection,
    hasher: &mut Sha256,
    mut collect: Option<&mut BTreeMap<String, String>>,
) -> Result<(), Box<dyn Error>> {
    let mut statement = db.prepare("SELECT key, value FROM meta ORDER BY key")?;
    let columns: Vec<String> = statement
        .column_names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    hash_bytes(hasher, b"meta");
    hasher.update((columns.len() as u64).to_le_bytes());
    for column in &columns {
        hash_bytes(hasher, column.as_bytes());
    }
    let mut rows = statement.query([])?;
    let mut row_count: u64 = 0;
    let mut schema_matches = false;
    while let Some(row) = rows.next()? {
        let key_ref = row.get_ref(0)?;
        let value_ref = row.get_ref(1)?;
        let key = key_ref.as_str()?;
        let value = value_ref.as_str()?;
        if key == "schema_version" {
            schema_matches = value == SCHEMA_VERSION;
        }
        hasher.update([1u8]);
        hash_value_ref(hasher, key_ref);
        hash_value_ref(hasher, value_ref);
        if let Some(map) = collect.as_deref_mut() {
            map.insert(key.to_owned(), value.to_owned());
        }
        row_count += 1;
    }
    hasher.update([0u8]);
    hasher.update(row_count.to_le_bytes());
    if !schema_matches {
        return Err(
            io::Error::other("index schema metadata does not match the store schema").into(),
        );
    }
    Ok(())
}

fn stream_table(
    db: &Connection,
    table_name: &str,
    sql: &str,
    hasher: &mut Sha256,
    mut collect: Option<&mut Vec<Map<String, Value>>>,
) -> Result<u64, Box<dyn Error>> {
    let mut statement = db.prepare(sql)?;
    let columns: Vec<String> = statement
        .column_names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    hash_bytes(hasher, table_name.as_bytes());
    hasher.update((columns.len() as u64).to_le_bytes());
    for column in &columns {
        hash_bytes(hasher, column.as_bytes());
    }
    let mut rows = statement.query([])?;
    let mut row_count: u64 = 0;
    while let Some(row) = rows.next()? {
        hasher.update([1u8]);
        if let Some(output) = collect.as_deref_mut() {
            let mut projected = Map::with_capacity(columns.len());
            for (index, column) in columns.iter().enumerate() {
                let cell = row.get_ref(index)?;
                hash_value_ref(hasher, cell);
                projected.insert(column.clone(), project_cell(cell)?);
            }
            output.push(projected);
        } else {
            for index in 0..columns.len() {
                hash_value_ref(hasher, row.get_ref(index)?);
            }
        }
        row_count += 1;
    }
    hasher.update([0u8]);
    hasher.update(row_count.to_le_bytes());
    Ok(row_count)
}

#[allow(clippy::type_complexity)]
fn stream_generation(
    db: &Connection,
    collect_metadata: bool,
    collect_rows: bool,
) -> Result<
    (
        BTreeMap<String, String>,
        GenerationFingerprint,
        Option<IndexRows>,
        bool,
    ),
    Box<dyn Error>,
> {
    let mut hasher = Sha256::new();
    hasher.update(b"semctx:index-generation-fingerprint:v1\0");
    let mut metadata = BTreeMap::new();
    stream_meta(db, &mut hasher, collect_metadata.then_some(&mut metadata))?;
    let mut rows = collect_rows.then(|| IndexRows {
        nodes: Vec::new(),
        edges: Vec::new(),
        evidence: Vec::new(),
        claims: Vec::new(),
    });
    let node_count = stream_table(
        db,
        "nodes",
        "SELECT * FROM nodes ORDER BY id",
        &mut hasher,
        rows.as_mut().map(|index| &mut index.nodes),
    )?;
    stream_table(
        db,
        "edges",
        "SELECT * FROM edges ORDER BY id",
        &mut hasher,
        rows.as_mut().map(|index| &mut index.edges),
    )?;
    stream_table(
        db,
        "evidence",
        "SELECT * FROM evidence ORDER BY id",
        &mut hasher,
        rows.as_mut().map(|index| &mut index.evidence),
    )?;
    stream_table(
        db,
        "claims",
        "SELECT * FROM claims ORDER BY id",
        &mut hasher,
        rows.as_mut().map(|index| &mut index.claims),
    )?;
    let fingerprint = GenerationFingerprint(hasher.finalize().into());
    Ok((metadata, fingerprint, rows, node_count > 0))
}

fn quiet_index_path(destination: &Path) -> io::Result<(&Path, &OsStr)> {
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !fs::symlink_metadata(parent)?.is_dir() {
        return Err(io::Error::other(
            "index parent must be an ordinary directory",
        ));
    }
    let name = destination
        .file_name()
        .ok_or_else(|| io::Error::other("index filename is missing"))?;
    for extension in ["-wal", "-shm", "-journal"] {
        let mut sidecar = name.to_os_string();
        sidecar.push(extension);
        match fs::symlink_metadata(parent.join(sidecar)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
            Ok(_) => return Err(io::Error::other("index staging sidecar exists")),
        }
    }
    Ok((parent, name))
}

fn publish_new_index(
    destination: &Path,
    parent: &Path,
    name: &OsStr,
    snapshot: Option<&IndexSnapshot>,
) -> Result<(), Box<dyn Error>> {
    let staging = tempfile::tempdir_in(parent)?;
    let prepared = staging.path().join(name);
    create_checkpointed_index(&prepared, snapshot)?;
    fs::hard_link(prepared, destination)?;
    Ok(())
}

type SchemaEntry = (String, String, String, Option<String>);

fn schema(db: &Connection) -> rusqlite::Result<Vec<SchemaEntry>> {
    let mut statement = db.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY type, name, tbl_name",
    )?;
    statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect()
}

fn write_into_pristine_index(
    destination: &Path,
    snapshot: &IndexSnapshot,
) -> Result<(), Box<dyn Error>> {
    let mut db = open_index_writer(destination)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_checkpointed_schema(&tx)?;
    let pristine: bool = tx.query_row(
        "SELECT (SELECT COUNT(*) FROM meta) = 1
            AND EXISTS (SELECT 1 FROM meta WHERE key = 'schema_version' AND value = ?1)
            AND NOT EXISTS (SELECT 1 FROM nodes)
            AND NOT EXISTS (SELECT 1 FROM edges)
            AND NOT EXISTS (SELECT 1 FROM evidence)
            AND NOT EXISTS (SELECT 1 FROM claims)
            AND NOT EXISTS (SELECT 1 FROM task_frames)
            AND NOT EXISTS (SELECT 1 FROM context_packs)",
        [SCHEMA_VERSION],
        |row| row.get(0),
    )?;
    if !pristine {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "index is not pristine").into());
    }
    write_rows(&tx, snapshot)?;
    tx.commit()?;
    Ok(())
}

fn open_index_writer(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(std::time::Duration::from_secs(1))?;
    Ok(db)
}

fn require_checkpointed_schema(db: &Connection) -> Result<(), Box<dyn Error>> {
    let mode: String = db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    let expected = Connection::open_in_memory()?;
    expected.execute_batch(SCHEMA_SQL)?;
    if mode != "delete" || schema(db)? != schema(&expected)? {
        return Err(io::Error::other("index is outside the checkpointed expected schema").into());
    }
    Ok(())
}

pub fn write_fresh_index(
    destination: &Path,
    snapshot: &IndexSnapshot,
) -> Result<(), Box<dyn Error>> {
    create_checkpointed_index(destination, Some(snapshot))
}

fn create_checkpointed_index(
    destination: &Path,
    snapshot: Option<&IndexSnapshot>,
) -> Result<(), Box<dyn Error>> {
    match fs::symlink_metadata(destination) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "index destination already exists",
            )
            .into());
        }
        Err(error) => return Err(error.into()),
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(destination)?;
    #[cfg(unix)]
    let open_path = {
        let parent = destination
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = destination
            .file_name()
            .ok_or_else(|| io::Error::other("index destination has no file name"))?;
        fs::canonicalize(parent)?.join(file_name)
    };
    #[cfg(not(unix))]
    let open_path = destination.to_path_buf();
    let mut db = Connection::open_with_flags(
        &open_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    initialize(&db)?;
    if let Some(snapshot) = snapshot {
        replace_index(&mut db, snapshot)?;
    }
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

    #[cfg(all(unix, feature = "anchored-first"))]
    #[test]
    fn qualified_build_marker_preserves_facts_and_rolls_back_a_refused_update()
    -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir(root.join(".semctx"))?;
        let database = root.join(".semctx/semctx.db");
        let snapshots = replacement_fixture()?;
        let anchor = FirstIndexWorkspace::from_root(root)?;
        anchor.publish_first_if(&snapshots[0], |_| Ok(()))?;
        let generation = capture_store_generation(&database)?;
        let rows = generation.raw_repository_rows()?;
        let before = fs::read(&database)?;
        assert!(
            anchor
                .mark_qualified_build_incomplete_if(&generation, || Err("changed inputs".into()))
                .is_err()
        );
        assert_eq!(fs::read(&database)?, before);
        anchor.mark_qualified_build_incomplete_if(&generation, || Ok(()))?;
        let marked = capture_store_generation(&database)?;
        assert_eq!(
            marked.metadata()["qualified_analysis_build_v1"],
            "incomplete"
        );
        let after = marked.raw_repository_rows()?;
        assert_eq!(after.nodes, rows.nodes);
        assert_eq!(after.edges, rows.edges);
        assert_eq!(after.claims, rows.claims);
        assert_eq!(after.evidence, rows.evidence);
        assert!(
            anchor
                .mark_qualified_build_incomplete_if(&generation, || Ok(()))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn initializes_once_and_remains_eligible_for_first_index() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("semctx.db");
        initialize_pristine_index(&database)?;
        let original = fs::read(&database)?;
        assert!(initialize_pristine_index(&database).is_err());
        assert_eq!(fs::read(&database)?, original);
        assert_eq!(directory.path().read_dir()?.count(), 1);
        write_initial_index(&database, &replacement_fixture()?[0])?;
        assert_ne!(fs::read(&database)?, original);
        Ok(())
    }

    #[test]
    fn task_frame_upsert_preserves_index_and_refuses_a_stale_generation()
    -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("semctx.db");
        let snapshots = replacement_fixture()?;
        write_fresh_index(&path, &snapshots[0])?;
        let db = Connection::open(&path)?;
        let initial = visible_index(&db)?;
        let generation = capture_index_generation(&path)?;
        let raw = generation.raw_repository_rows()?;
        assert_eq!(json!(raw.nodes), initial["rows"]["nodes"]);
        assert_eq!(json!(raw.edges), initial["rows"]["edges"]);
        assert_eq!(json!(raw.evidence), initial["rows"]["evidence"]);
        let mut frame = json!({"id":"task:a","rawTask":"task","mode":"audit","createdAt":"2026-01-01T10:00:00.000Z"});
        save_index_task_frame(&path, &generation, &frame)?;
        frame["mode"] = json!("bugfix");
        save_index_task_frame(&path, &generation, &frame)?;
        let recorded = query(
            &db,
            "SELECT id,raw_task,payload,created_at FROM task_frames",
        )?;
        assert_eq!(
            recorded,
            vec![json!({
                "id": "task:a", "raw_task": "task",
                "payload": frame.to_string(), "created_at": frame["createdAt"],
            })]
        );
        assert_eq!(visible_index(&db)?, initial);
        db.execute_batch("UPDATE nodes SET name = 'another generation';")?;
        frame["mode"] = json!("security");
        assert!(save_index_task_frame(&path, &generation, &frame).is_err());
        assert_eq!(
            query(
                &db,
                "SELECT id,raw_task,payload,created_at FROM task_frames"
            )?,
            recorded
        );
        Ok(())
    }

    fn task_frame(id: &str, time: &str) -> Value {
        json!({
            "id": id, "rawTask":"task","mode":"audit","capabilities":[],"observedBehavior":[],
            "expectedBehavior":[],"boundedContexts":[],"hardInvariants":[],"softConstraints":[],
            "acceptanceEvidence":[],"nonGoals":[],"riskSurfaces":[],"hypotheses":[],
            "createdAt": time, "extension":"preserve",
        })
    }

    #[test]
    fn context_pack_selects_named_or_latest_frame_and_preserves_generation()
    -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("semctx.db");
        write_fresh_index(&path, &replacement_fixture()?[0])?;
        assert!(capture_context_pack_inputs(&path, None)?.is_none());
        let index = capture_index_generation(&path)?;
        let first = task_frame("task:a", "2026-01-01T10:00:00.000Z");
        let latest = task_frame("task:b", "2026-01-02T10:00:00.000Z");
        save_index_task_frame(&path, &index, &first)?;
        save_index_task_frame(&path, &index, &latest)?;
        assert!(capture_context_pack_inputs(&path, Some("missing"))?.is_none());
        let named = capture_context_pack_inputs(&path, Some("task:a"))?.ok_or("missing frame")?;
        assert_eq!(named.task_frame(), &first);
        let selected = capture_context_pack_inputs(&path, None)?.ok_or("missing latest")?;
        assert_eq!(selected.task_frame(), &latest);
        let db = Connection::open(&path)?;
        let expected = visible_index(&db)?;
        let observed = selected.raw_repository_rows()?;
        assert_eq!(json!(observed.nodes), expected["rows"]["nodes"]);
        assert_eq!(json!(observed.edges), expected["rows"]["edges"]);
        assert_eq!(json!(observed.evidence), expected["rows"]["evidence"]);
        let pack =
            json!({"taskFrame": latest, "generatedAt": "2026-01-03T10:00:00.000Z", "unknowns": []});
        save_index_context_pack(&path, &selected, &pack)?;
        assert!(save_index_context_pack(&path, &named, &pack).is_err());
        assert_eq!(visible_index(&db)?, expected);
        let recorded = query(
            &db,
            "SELECT id,task_id,payload,generated_at FROM context_packs",
        )?;
        assert_eq!(
            recorded,
            vec![json!({
                "id": "task:b", "task_id": "task:b", "payload": pack.to_string(),
                "generated_at": pack["generatedAt"],
            })]
        );
        Ok(())
    }

    #[test]
    fn context_pack_detects_graph_and_selected_frame_drift() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("semctx.db");
        write_fresh_index(&path, &replacement_fixture()?[0])?;
        let index = capture_index_generation(&path)?;
        let first = task_frame("task:a", "2026-01-01T10:00:00.000Z");
        save_index_task_frame(&path, &index, &first)?;
        let expected = capture_context_pack_inputs(&path, None)?.ok_or("missing frame")?;
        let pack = json!({"taskFrame": first, "generatedAt": "2026-01-03T10:00:00.000Z"});
        let latest = task_frame("task:b", "2026-01-02T10:00:00.000Z");
        save_index_task_frame(&path, &index, &latest)?;
        assert!(save_index_context_pack(&path, &expected, &pack).is_err());
        let db = Connection::open(&path)?;
        let named =
            capture_context_pack_inputs(&path, Some("task:a"))?.ok_or("missing named frame")?;
        db.execute_batch("UPDATE task_frames SET raw_task = 'different' WHERE id = 'task:a';")?;
        assert!(save_index_context_pack(&path, &named, &pack).is_err());
        assert!(capture_context_pack_inputs(&path, Some("task:a")).is_err());
        db.execute_batch("UPDATE task_frames SET raw_task = 'task' WHERE id = 'task:a';")?;
        let named =
            capture_context_pack_inputs(&path, Some("task:a"))?.ok_or("missing named frame")?;
        db.execute_batch("UPDATE nodes SET name = 'different';")?;
        assert!(save_index_context_pack(&path, &named, &pack).is_err());
        assert!(query(&db, "SELECT * FROM context_packs")?.is_empty());
        db.execute_batch("UPDATE task_frames SET payload = '{}' WHERE id = 'task:a';")?;
        assert!(capture_context_pack_inputs(&path, None).is_err());
        assert!(capture_context_pack_inputs(&path, Some("task:b"))?.is_some());
        Ok(())
    }

    #[cfg(all(any(unix, windows), feature = "anchored-first"))]
    #[test]
    fn anchored_pristine_publication_matches_existing_pristine_storage()
    -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace)?;
        let database = workspace.join("semctx.db");
        let reference = root.join("reference.db");
        initialize_pristine_index(&reference)?;
        let expected = visible_index(&Connection::open(&reference)?)?;
        let anchor = FirstIndexWorkspace::from_root(&root)?;

        let refusal = anchor.publish_pristine_if(|| Err("workspace preflight changed".into()));
        assert_eq!(
            refusal.unwrap_err().to_string(),
            "workspace preflight changed"
        );
        assert_eq!(fs::read_dir(&workspace)?.count(), 0);

        anchor.publish_pristine_if(|| Ok(()))?;
        let actual = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(visible_index(&actual)?, expected);
        let mode: String = actual.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        assert_eq!(mode, "delete");
        assert_eq!(fs::read_dir(&workspace)?.count(), 1);
        assert!(
            anchor
                .publish_pristine_if(|| panic!("destination already exists"))
                .is_err()
        );
        Ok(())
    }

    #[cfg(all(unix, feature = "anchored-first"))]
    #[test]
    fn anchored_pristine_publication_refuses_replaced_workspace() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let workspace = root.join(".semctx");
        let retired = root.join("previous");
        fs::create_dir(&workspace)?;
        let anchor = FirstIndexWorkspace::from_root(&root)?;
        let result = anchor.publish_pristine_if(|| {
            fs::rename(&workspace, &retired)?;
            fs::create_dir(&workspace)?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read_dir(&workspace)?.count(), 0);
        assert_eq!(fs::read_dir(&retired)?.count(), 0);
        Ok(())
    }

    #[cfg(all(any(unix, windows), feature = "anchored-first"))]
    #[test]
    fn late_index_replacement_refusal_preserves_published_generation() -> Result<(), Box<dyn Error>>
    {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace)?;
        let database = workspace.join("semctx.db");
        let snapshots = replacement_fixture()?;
        write_fresh_index(&database, &snapshots[0])?;
        let before = fs::read(&database)?;
        let expected = capture_index_generation(&database)?;
        let anchor = FirstIndexWorkspace::from_root(&root)?;
        let refused = anchor.replace_existing_if(&expected, &snapshots[1], || {
            Err("input observation changed".into())
        });
        assert_eq!(
            refused.unwrap_err().to_string(),
            "input observation changed"
        );
        assert_eq!(fs::read(&database)?, before);
        assert!(quiet_index_path(&database).is_ok());
        anchor.replace_existing_if(&expected, &snapshots[1], || Ok(()))?;
        let updated = capture_index_generation(&database)?;
        assert_eq!(
            updated.metadata()["marker"],
            snapshots[1].metadata["marker"]
        );
        Ok(())
    }

    #[test]
    fn replacing_navigation_with_an_ordinary_index_is_atomic() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("semctx.db");
        let mut snapshots = replacement_fixture()?;
        snapshots[0]
            .metadata
            .insert("native_partial_index_v1".into(), "previous".into());
        snapshots[1]
            .metadata
            .insert("control_index_snapshot_v1".into(), "current".into());
        write_fresh_index(&database, &snapshots[0])?;
        let previous = capture_index_generation(&database)?;
        assert!(
            change_index_generation_if(&database, &previous, Some(&snapshots[1]), || Err(
                "late input change".into()
            ))
            .is_err()
        );
        assert_eq!(
            capture_index_generation(&database)?.metadata()["native_partial_index_v1"],
            "previous"
        );
        replace_index_generation(&database, &previous, &snapshots[1])?;
        let current = capture_index_generation(&database)?;
        assert!(!current.metadata().contains_key("native_partial_index_v1"));
        assert_eq!(current.metadata()["control_index_snapshot_v1"], "current");
        assert!(replace_index_generation(&database, &current, &snapshots[0]).is_err());
        snapshots[0]
            .metadata
            .insert("control_index_snapshot_v1".into(), "conflict".into());
        assert!(replace_index_generation(&database, &current, &snapshots[0]).is_err());
        assert_eq!(
            capture_index_generation(&database)?.metadata(),
            current.metadata()
        );
        Ok(())
    }

    #[test]
    fn replacement_keeps_attestations_tasks_and_context_changes() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("semctx.db");
        let snapshots = replacement_fixture()?;
        write_fresh_index(&database, &snapshots[0])?;
        let db = Connection::open(&database)?;
        db.execute_batch(
            "INSERT INTO meta VALUES ('control_attestation_index_v1','attestations');
             INSERT INTO task_frames VALUES ('existing','task','{}','date');",
        )?;
        let expected = capture_index_generation(&database)?;
        db.execute_batch("INSERT INTO context_packs VALUES ('new','existing','{}','date');")?;
        replace_index_generation(&database, &expected, &snapshots[1])?;
        let updated = capture_index_generation(&database)?;
        assert_eq!(
            updated.metadata()["control_attestation_index_v1"],
            "attestations"
        );
        assert_eq!(
            updated.metadata()["marker"],
            snapshots[1].metadata["marker"]
        );
        assert_eq!(
            query(&db, "SELECT id FROM task_frames")?,
            vec![json!({"id":"existing"})]
        );
        assert_eq!(
            query(&db, "SELECT id FROM context_packs")?,
            vec![json!({"id":"new"})]
        );
        assert!(replace_index_generation(&database, &expected, &snapshots[0]).is_err());
        Ok(())
    }

    #[test]
    fn replacement_refuses_fact_drift_and_rolls_back_insert_failure() -> Result<(), Box<dyn Error>>
    {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("semctx.db");
        let mut snapshots = replacement_fixture()?;
        write_fresh_index(&database, &snapshots[0])?;
        let db = Connection::open(&database)?;
        let expected = capture_index_generation(&database)?;
        db.execute_batch("UPDATE nodes SET name = 'concurrent writer';")?;
        let changed = visible_index(&db)?;
        assert!(replace_index_generation(&database, &expected, &snapshots[1]).is_err());
        assert_eq!(visible_index(&db)?, changed);
        let expected = capture_index_generation(&database)?;
        snapshots[1].claims[0].authority = f64::NAN;
        assert!(replace_index_generation(&database, &expected, &snapshots[1]).is_err());
        assert_eq!(visible_index(&db)?, changed);
        Ok(())
    }

    #[test]
    fn publishes_first_index_from_absent_or_initialized_database() -> Result<(), Box<dyn Error>> {
        let snapshots = replacement_fixture()?;
        for initialized in [false, true] {
            let directory = tempfile::tempdir()?;
            let database = directory.path().join("semctx.db");
            if initialized {
                let db = Connection::open(&database)?;
                initialize(&db)?;
                finish(&db)?;
            }
            write_initial_index(&database, &snapshots[0])?;
            let db = Connection::open(&database)?;
            let published = visible_index(&db)?;
            let mut expected = Connection::open_in_memory()?;
            initialize(&expected)?;
            replace_index(&mut expected, &snapshots[0])?;
            assert_eq!(published, visible_index(&expected)?);
            let checkpointed: String =
                db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
            assert_eq!(checkpointed, "delete");
            assert!(write_initial_index(&database, &snapshots[1]).is_err());
            assert_eq!(visible_index(&db)?, published);
            assert_eq!(directory.path().read_dir()?.count(), 1);
        }
        Ok(())
    }

    #[test]
    fn simultaneous_replacements_cannot_both_claim_one_prior_generation()
    -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("semctx.db");
        let mut snapshots = replacement_fixture()?;
        write_fresh_index(&database, &snapshots[0])?;
        let expected = capture_index_generation(&database)?;
        snapshots[0]
            .metadata
            .insert("marker".into(), "different".into());
        let barrier = std::sync::Barrier::new(2);
        let write = |index: usize| {
            barrier.wait();
            replace_index_generation(&database, &expected, &snapshots[index]).is_ok()
        };
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| write(0));
            let second = write(1);
            (first.join().unwrap(), second)
        });
        assert_ne!(first, second, "exactly one replacement must succeed");
        let winner = &snapshots[usize::from(second)];
        let reference = directory.path().join("expected.db");
        write_fresh_index(&reference, winner)?;
        assert_eq!(
            visible_index(&Connection::open(database)?)?,
            visible_index(&Connection::open(reference)?)?
        );
        Ok(())
    }

    #[test]
    fn first_index_refuses_non_pristine_databases_and_sidecars() -> Result<(), Box<dyn Error>> {
        let snapshots = replacement_fixture()?;
        let variants = [
            "INSERT INTO meta VALUES ('other', 'preserve')",
            "UPDATE meta SET value='99' WHERE key='schema_version'",
            "INSERT INTO task_frames VALUES ('id','task','{}','date')",
            "INSERT INTO context_packs VALUES ('id','task','{}','date')",
            "CREATE TABLE foreign_content (id INTEGER)",
            "CREATE TRIGGER foreign_trigger AFTER INSERT ON nodes BEGIN DELETE FROM meta; END",
        ];
        for variant in variants {
            let directory = tempfile::tempdir()?;
            let database = directory.path().join("semctx.db");
            let db = Connection::open(&database)?;
            initialize(&db)?;
            db.execute_batch(variant)?;
            finish(&db)?;
            drop(db);
            let before = fs::read(&database)?;
            assert!(
                write_initial_index(&database, &snapshots[0]).is_err(),
                "{variant}"
            );
            assert_eq!(fs::read(&database)?, before, "{variant}");
        }
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("semctx.db");
        let sidecar = directory.path().join("semctx.db-journal");
        fs::write(&sidecar, "foreign sidecar")?;
        assert!(write_initial_index(&database, &snapshots[0]).is_err());
        assert!(!database.exists());
        assert_eq!(fs::read(&sidecar)?, b"foreign sidecar");
        fs::remove_file(sidecar)?;
        fs::write(&database, "foreign database")?;
        assert!(write_initial_index(&database, &snapshots[0]).is_err());
        assert_eq!(fs::read(&database)?, b"foreign database");
        Ok(())
    }

    #[test]
    fn simultaneous_first_writes_publish_one_complete_generation() -> Result<(), Box<dyn Error>> {
        let snapshots = replacement_fixture()?;
        for initialized in [false, true] {
            let directory = tempfile::tempdir()?;
            let database = directory.path().join("semctx.db");
            if initialized {
                let db = Connection::open(&database)?;
                initialize(&db)?;
                finish(&db)?;
            }
            let barrier = std::sync::Barrier::new(2);
            let write = |index: usize| {
                barrier.wait();
                write_initial_index(&database, &snapshots[index]).is_ok()
            };
            let (first, second) = std::thread::scope(|scope| {
                let first = scope.spawn(|| write(0));
                let second = write(1);
                (first.join().unwrap(), second)
            });
            assert_ne!(first, second, "exactly one first write must succeed");
            let winner = usize::from(second);
            let mut expected = Connection::open_in_memory()?;
            initialize(&expected)?;
            replace_index(&mut expected, &snapshots[winner])?;
            assert_eq!(
                visible_index(&Connection::open(&database)?)?,
                visible_index(&expected)?
            );
        }
        Ok(())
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

    #[test]
    fn streaming_fingerprint_detects_direct_sql_mutation_on_every_table()
    -> Result<(), Box<dyn Error>> {
        let snapshots = replacement_fixture()?;
        let mutations = [
            ("meta", "INSERT INTO meta VALUES ('extra_drift', '1');"),
            ("nodes", "UPDATE nodes SET name = 'mutated-node';"),
            ("edges", "UPDATE edges SET metadata = '{\"drifted\":true}';"),
            ("evidence", "UPDATE evidence SET start_line = 999;"),
            ("claims", "UPDATE claims SET statement = 'mutated-claim';"),
        ];
        for (table, sql) in mutations {
            let directory = tempfile::tempdir()?;
            let database = directory.path().join("semctx.db");
            write_fresh_index(&database, &snapshots[0])?;
            let expected = capture_index_generation(&database)?;
            let db = Connection::open(&database)?;
            db.execute_batch(sql)?;
            assert!(
                replace_index_generation(&database, &expected, &snapshots[1]).is_err(),
                "expected direct mutation on {table} to be refused"
            );
            assert!(
                expected.raw_repository_rows().is_err(),
                "expected raw_repository_rows to fail closed after mutation on {table}"
            );
        }
        Ok(())
    }

    #[test]
    fn streaming_fingerprint_handles_high_volume_generation_replacement()
    -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let database = directory.path().join("semctx.db");
        let count = 2_000usize;
        let nodes: Vec<Node> = (0..count)
            .map(|i| Node {
                id: format!("sym:function:src/f{i}.ts:fn{i}"),
                kind: "function".into(),
                name: format!("fn{i}"),
                file_path: Some(format!("src/f{i}.ts")),
                bounded_context: None,
                exported: Some(true),
                evidence: Vec::new(),
                tags: Vec::new(),
                metadata: json!({}),
            })
            .collect();
        let edges: Vec<Edge> = (0..count)
            .map(|i| Edge {
                id: format!("edge:calls:e{i:06}"),
                kind: "calls".into(),
                from: format!("sym:function:src/f{i}.ts:fn{i}"),
                to: format!(
                    "sym:function:src/f{}.ts:fn{}",
                    (i + 1) % count,
                    (i + 1) % count
                ),
                evidence: Vec::new(),
                metadata: json!({}),
            })
            .collect();
        let evidence: Vec<Evidence> = (0..count)
            .map(|i| Evidence {
                id: format!("ev:code:src/f{i}.ts:1:1"),
                source_kind: "code".into(),
                file_path: format!("src/f{i}.ts"),
                start_line: Some(1),
                end_line: Some(1),
                excerpt: None,
            })
            .collect();
        let claims: Vec<Claim> = (0..count)
            .map(|i| Claim {
                id: format!("claim:contract:c{i:06}"),
                kind: "contract".into(),
                statement: format!("Contract {i}"),
                subject_node_ids: vec![format!("sym:function:src/f{i}.ts:fn{i}")],
                evidence_ids: vec![format!("ev:code:src/f{i}.ts:1:1")],
                authority: 0.9,
                freshness: 0.9,
                confidence: 0.85,
                verification_status: "statically_verified".into(),
                valid_from: None,
                valid_until: None,
                tags: Vec::new(),
            })
            .collect();
        // 8,000 total rows across nodes/edges/evidence/claims.
        let large = IndexSnapshot {
            graph: Graph { nodes, edges },
            evidence,
            claims,
            metadata: BTreeMap::from([("marker".into(), "large-v1".into())]),
        };
        write_fresh_index(&database, &large)?;
        let gen1 = capture_index_generation(&database)?;
        assert_eq!(gen1.metadata()["marker"], "large-v1");
        let gen1_repeat = capture_store_generation(&database)?;
        assert_eq!(gen1.fingerprint, gen1_repeat.fingerprint);

        let snapshots = replacement_fixture()?;
        replace_index_generation(&database, &gen1, &snapshots[1])?;
        assert!(replace_index_generation(&database, &gen1, &snapshots[0]).is_err());
        let gen2 = capture_index_generation(&database)?;
        assert_ne!(gen1.fingerprint, gen2.fingerprint);
        assert_eq!(gen2.metadata()["marker"], snapshots[1].metadata["marker"]);
        Ok(())
    }
}
