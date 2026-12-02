#![cfg(all(windows, feature = "anchored-first"))]

use std::fs;
use std::io;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot};
use serde_json::json;

fn open_workspace(root: &Path) -> FirstIndexWorkspace {
    fs::create_dir(root.join(".semctx")).unwrap();
    FirstIndexWorkspace::from_root(root).unwrap()
}

fn snapshot() -> IndexSnapshot {
    serde_json::from_value(json!({
        "graph": {"nodes": [], "edges": []},
        "claims": [], "evidence": [],
        "metadata": {"sentinel": "candidate"}
    }))
    .unwrap()
}

#[test]
fn first_index_is_readable_without_sqlite_sidecars() {
    let directory = tempfile::tempdir().unwrap();
    let anchor = open_workspace(directory.path());
    let workspace = anchor.root_path().join(".semctx");
    anchor.publish_first_if(&snapshot(), |_| Ok(())).unwrap();
    let database = workspace.join("semctx.db");
    let connection =
        Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let sentinel: String = connection
        .query_row("SELECT value FROM meta WHERE key = 'sentinel'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(sentinel, "candidate");
    assert_eq!(fs::read_dir(workspace).unwrap().count(), 1);
}

#[test]
fn each_incumbent_is_preserved_without_staging() {
    for name in [
        "semctx.db",
        "semctx.db-wal",
        "semctx.db-shm",
        "semctx.db-journal",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let anchor = open_workspace(directory.path());
        let workspace = anchor.root_path().join(".semctx");
        let existing = workspace.join(name);
        fs::write(&existing, b"existing").unwrap();
        let error = anchor
            .publish_first_if(&snapshot(), |_| panic!("unexpected validation"))
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(existing).unwrap(), b"existing");
        assert_eq!(fs::read_dir(workspace).unwrap().count(), 1);
    }
}

#[test]
fn first_index_preserves_an_incumbent_that_appears_during_validation() {
    let directory = tempfile::tempdir().unwrap();
    let anchor = open_workspace(directory.path());
    let workspace = anchor.root_path().join(".semctx");
    let destination = workspace.join("semctx.db");
    let attempted = anchor.publish_first_if(&snapshot(), |staging| {
        assert!(staging.symlink_metadata()?.is_file());
        assert_eq!(staging.parent(), Some(workspace.as_path()));
        fs::write(&destination, b"incumbent")?;
        Ok(())
    });
    let error = attempted.unwrap_err();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(destination).unwrap(), b"incumbent");
    assert_eq!(fs::read_dir(workspace).unwrap().count(), 1);
}
