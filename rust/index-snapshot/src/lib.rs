mod sql_facts;

pub use sql_facts::{
    decode_index_fact_rows, decode_index_facts, decode_index_inspection_facts,
    decode_markdown_relation_facts, decode_markdown_relation_rows, decode_repository_facts,
    decode_sql_fact_rows, decode_sql_facts, decode_sql_inspection_facts,
    decode_typescript_root_adr_rows, read_sql_facts,
};

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Map, Value};
use url::Url;

#[derive(Debug)]
pub enum ReadinessError {
    ConfigInvalid,
    ConfigNotFound,
    RepoNotIndexed,
    ActiveSidecars,
    Inspect(io::Error),
    InvalidDatabaseUri,
    Sqlite(rusqlite::Error),
}

impl ReadinessError {
    pub fn index_health_is_unavailable(&self, root: &Path) -> bool {
        let Self::Sqlite(rusqlite::Error::SqliteFailure(error, _)) = self else {
            return false;
        };
        match error.code {
            rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt => true,
            rusqlite::ErrorCode::Unknown => open_immutable_index(root)
                .ok()
                .and_then(|connection| {
                    connection.query_row(
                        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'nodes' COLLATE NOCASE AND type IN ('table', 'view'))",
                        [],
                        |row| row.get::<_, bool>(0),
                    ).ok()
                })
                == Some(true),
            _ => false,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct IndexHealthSnapshot {
    pub plane_a_index_snapshot: Option<String>,
    pub control_index_snapshot: Option<String>,
    pub unresolved_reference_index: Option<String>,
    pub observed_hunk_index: Option<String>,
    pub attestation_index: Option<String>,
    pub schema_version: Option<String>,
    pub nodes: Vec<Map<String, Value>>,
    pub edges: Vec<Map<String, Value>>,
    pub evidence: Vec<Map<String, Value>>,
    pub claims: Vec<Map<String, Value>>,
}

pub fn read_checkpointed_index_health_snapshot(
    root: &Path,
) -> Result<IndexHealthSnapshot, ReadinessError> {
    let mut connection = open_checkpointed_index(root)?;
    let connection = connection.transaction().map_err(ReadinessError::Sqlite)?;
    Ok(IndexHealthSnapshot {
        plane_a_index_snapshot: read_meta(&connection, "plane_a_index_snapshot_v1")?,
        control_index_snapshot: read_meta(&connection, "control_index_snapshot_v1")?,
        unresolved_reference_index: read_meta(
            &connection,
            "plane_a_unresolved_reference_index_v1",
        )?,
        observed_hunk_index: read_meta(&connection, "control_observed_hunks_v1")?,
        attestation_index: read_meta(&connection, "control_attestation_index_v1")?,
        schema_version: read_meta(&connection, "schema_version")?,
        nodes: read_rows(&connection, "SELECT * FROM nodes ORDER BY id")?,
        edges: read_rows(&connection, "SELECT * FROM edges ORDER BY id")?,
        evidence: read_rows(&connection, "SELECT * FROM evidence ORDER BY id")?,
        claims: read_rows(&connection, "SELECT * FROM claims ORDER BY id")?,
    })
}

pub fn read_checkpointed_index_summary(
    root: &Path,
) -> Result<(String, i64, String), ReadinessError> {
    let connection = open_checkpointed_index(root)?;
    let count = connection
        .query_row("SELECT COUNT(*) FROM claims", [], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(ReadinessError::Sqlite)?;
    Ok((
        read_meta(&connection, "node_count")?.unwrap_or_else(|| "0".into()),
        count,
        read_meta(&connection, "indexed_at")?.unwrap_or_else(|| "?".into()),
    ))
}

pub fn read_qualified_build_status(root: &Path) -> Result<Option<String>, ReadinessError> {
    let connection = open_checkpointed_index(root)?;
    read_meta(&connection, "qualified_analysis_build_v1")
}

pub fn checkpointed_database_path(root: &Path) -> Result<PathBuf, ReadinessError> {
    let database = inspect_database_path(root)?;
    if database.wal_sidecars || database.rollback_journal {
        return Err(ReadinessError::ActiveSidecars);
    }
    Ok(database.path)
}

pub fn check_no_active_wal_sidecars(root: &Path) -> Result<(), ReadinessError> {
    if inspect_database_path(root)?.wal_sidecars {
        return Err(ReadinessError::ActiveSidecars);
    }
    Ok(())
}

struct DatabaseInspection {
    path: PathBuf,
    wal_sidecars: bool,
    rollback_journal: bool,
}

fn inspect_database_path(root: &Path) -> Result<DatabaseInspection, ReadinessError> {
    let workspace = root.join(".semctx");
    check_entry(&workspace, true).map_err(|_| ReadinessError::ConfigInvalid)?;
    check_entry(&workspace.join("context-packs"), true)
        .map_err(|_| ReadinessError::ConfigInvalid)?;
    let config = workspace.join("config.json");
    let database = workspace.join("semctx.db");
    let config_present = check_entry(&config, false).map_err(|_| ReadinessError::ConfigInvalid)?;
    let database_present =
        check_entry(&database, false).map_err(|_| ReadinessError::ConfigInvalid)?;
    check_entry(&workspace.join("verification-state.json"), false)
        .map_err(|_| ReadinessError::ConfigInvalid)?;
    if !config_present {
        return Err(ReadinessError::ConfigNotFound);
    }
    if !database_present {
        return Err(ReadinessError::RepoNotIndexed);
    }
    let wal = check_entry(&workspace.join("semctx.db-wal"), false)?;
    let shm = check_entry(&workspace.join("semctx.db-shm"), false)?;
    let journal = check_entry(&workspace.join("semctx.db-journal"), false)?;
    Ok(DatabaseInspection {
        path: database,
        wal_sidecars: wal || shm,
        rollback_journal: journal,
    })
}

pub fn check_checkpointed_index_ready(root: &Path) -> Result<(), ReadinessError> {
    open_checkpointed_index(root).map(drop)
}

#[cfg(unix)]
pub fn read_immutable_checkpointed_index<T>(
    root: &Path,
    read: impl FnOnce(&Connection) -> Result<T, Box<dyn std::error::Error>>,
) -> Result<T, Box<dyn std::error::Error>> {
    read_immutable_unix_index(|| checkpointed_database_path(root), None, read)
}

#[cfg(unix)]
pub fn read_immutable_staged_index<T>(
    staging: &Path,
    retained: &fs::File,
    read: impl FnOnce(&Connection) -> Result<T, Box<dyn std::error::Error>>,
) -> Result<T, Box<dyn std::error::Error>> {
    read_immutable_unix_index(
        || {
            if !check_entry(staging, true)? {
                return Err(ReadinessError::RepoNotIndexed);
            }
            for sidecar in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
                if check_entry(&staging.join(sidecar), false)? {
                    return Err(ReadinessError::ActiveSidecars);
                }
            }
            let database = staging.join("semctx.db");
            if !check_entry(&database, false)? {
                return Err(ReadinessError::RepoNotIndexed);
            }
            Ok(database)
        },
        Some(retained),
        read,
    )
}

#[cfg(unix)]
fn read_immutable_unix_index<T>(
    database: impl Fn() -> Result<PathBuf, ReadinessError>,
    retained: Option<&fs::File>,
    read: impl FnOnce(&Connection) -> Result<T, Box<dyn std::error::Error>>,
) -> Result<T, Box<dyn std::error::Error>> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;

    let path = database().map_err(|error| io::Error::other(format!("{error:?}")))?;
    let mut held = fs::File::open(&path)?;
    let stamp = |metadata: &fs::Metadata| {
        (
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
    };
    let initial = held.metadata()?;
    let entry = fs::symlink_metadata(&path)?;
    let retains_entry = || -> io::Result<bool> {
        retained
            .map(|file| {
                file.metadata()
                    .map(|metadata| stamp(&metadata) == stamp(&initial))
            })
            .transpose()
            .map(|same| same.unwrap_or(true))
    };
    if !initial.is_file()
        || !entry.is_file()
        || stamp(&initial) != stamp(&entry)
        || !retains_entry()?
    {
        return Err(
            io::Error::other("index entry changed before immutable generation capture").into(),
        );
    }
    let mut header = [0; 20];
    held.read_exact(&mut header)?;
    if &header[..16] != b"SQLite format 3\0" || header[18..] != [1, 1] {
        return Err(io::Error::other("index header is not checkpointed").into());
    }

    let connection = open_immutable_index_path(&path, OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(|error| io::Error::other(format!("{error:?}")))?;
    let observed = read(&connection)?;
    drop(connection);
    let after_path = database().map_err(|error| io::Error::other(format!("{error:?}")))?;
    let after = fs::symlink_metadata(&path)?;
    if after_path != path
        || !after.is_file()
        || stamp(&initial) != stamp(&held.metadata()?)
        || stamp(&initial) != stamp(&after)
        || !retains_entry()?
    {
        return Err(
            io::Error::other("index entry changed during immutable generation capture").into(),
        );
    }
    Ok(observed)
}

#[cfg(windows)]
pub fn read_held_immutable_index<T>(
    root: &Path,
    read: impl FnOnce(&Connection) -> Result<T, Box<dyn std::error::Error>>,
) -> Result<T, Box<dyn std::error::Error>> {
    let path =
        checkpointed_database_path(root).map_err(|error| io::Error::other(format!("{error:?}")))?;
    let connection = open_immutable_index_path(&path, OpenFlags::SQLITE_OPEN_NOFOLLOW)
        .map_err(|error| io::Error::other(format!("{error:?}")))?;
    let observed = read(&connection)?;
    drop(connection);
    if checkpointed_database_path(root).map_err(|error| io::Error::other(format!("{error:?}")))?
        != path
    {
        return Err(io::Error::other("held index path changed during readback").into());
    }
    Ok(observed)
}

fn open_immutable_index(root: &Path) -> Result<Connection, ReadinessError> {
    let path = checkpointed_database_path(root)?;
    #[cfg(unix)]
    let open_path = {
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let file_name = path.file_name().ok_or(ReadinessError::InvalidDatabaseUri)?;
        fs::canonicalize(parent)
            .map_err(ReadinessError::Inspect)?
            .join(file_name)
    };
    #[cfg(not(unix))]
    let open_path = path;
    open_immutable_index_path(&open_path, OpenFlags::SQLITE_OPEN_NOFOLLOW)
}

fn open_immutable_index_path(path: &Path, flags: OpenFlags) -> Result<Connection, ReadinessError> {
    let absolute = std::path::absolute(path).map_err(ReadinessError::Inspect)?;
    let mut uri = Url::from_file_path(absolute).map_err(|()| ReadinessError::InvalidDatabaseUri)?;
    uri.set_query(Some("immutable=1"));
    Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | flags,
    )
    .map_err(ReadinessError::Sqlite)
}

fn open_checkpointed_index(root: &Path) -> Result<Connection, ReadinessError> {
    let connection = open_immutable_index(root)?;
    let has_nodes: bool = connection
        .query_row("SELECT EXISTS(SELECT 1 FROM nodes)", [], |row| row.get(0))
        .map_err(ReadinessError::Sqlite)?;
    if !has_nodes {
        return Err(ReadinessError::RepoNotIndexed);
    }
    Ok(connection)
}

fn read_meta(connection: &Connection, key: &str) -> Result<Option<String>, ReadinessError> {
    connection
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .optional()
        .map_err(ReadinessError::Sqlite)
}

fn read_rows(
    connection: &Connection,
    query: &str,
) -> Result<Vec<Map<String, Value>>, ReadinessError> {
    let select = || -> rusqlite::Result<_> {
        let mut statement = connection.prepare(query)?;
        let column_names: Vec<_> = statement
            .column_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        let rows = statement.query_map([], |row| {
            column_names
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    let value = match row.get_ref(index)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(value) => Value::from(value),
                        ValueRef::Real(value) if value.is_finite() => Value::from(value),
                        ValueRef::Text(_) => Value::from(row.get::<_, String>(index)?),
                        value => {
                            return Err(rusqlite::Error::InvalidColumnType(
                                index,
                                name.clone(),
                                value.data_type(),
                            ));
                        }
                    };
                    Ok((name.clone(), value))
                })
                .collect()
        })?;
        rows.collect()
    };
    select().map_err(ReadinessError::Sqlite)
}

fn check_entry(path: &Path, directory: bool) -> Result<bool, ReadinessError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if directory && metadata.is_dir() || !directory && metadata.is_file() => {
            Ok(true)
        }
        Ok(_) => Err(ReadinessError::ConfigInvalid),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(ReadinessError::Inspect(error)),
    }
}
