use crate::Failure;
use semctx_index_snapshot::{
    IndexHealthSnapshot, decode_index_facts, read_checkpointed_index_health_snapshot,
};
use serde_json::Value;
use std::path::Path;

pub(super) fn open(root: &Path) -> Result<IndexHealthSnapshot, Failure> {
    read_checkpointed_index_health_snapshot(root)
        .map_err(|error| format!("cannot read checkpointed index: {error:?}").into())
}

pub(super) fn bound_rows(
    snapshot: IndexHealthSnapshot,
    projected: &Value,
) -> Result<Value, Failure> {
    if snapshot.attestation_index.is_some() {
        return Err("unsupported persisted attestation index".into());
    }
    for (key, stored) in [
        ("schema_version", &snapshot.schema_version),
        (
            "control_index_snapshot_v1",
            &snapshot.control_index_snapshot,
        ),
        ("control_observed_hunks_v1", &snapshot.observed_hunk_index),
        (
            "plane_a_index_snapshot_v1",
            &snapshot.plane_a_index_snapshot,
        ),
        (
            "plane_a_unresolved_reference_index_v1",
            &snapshot.unresolved_reference_index,
        ),
    ] {
        if stored.as_deref() != projected["metadata"][key].as_str() {
            return Err(format!("persisted binding mismatch: {key}").into());
        }
    }
    let observed = decode_index_facts(snapshot)?;
    let observed_hash = semctx_index_publication::repository_facts_hash(&observed)?;
    if projected["seal"]["repositoryGraphHash"] != observed_hash {
        return Err("persisted repository graph does not match the retained projection".into());
    }
    Ok(observed)
}

#[cfg(test)]
mod tests {
    use super::{Failure, bound_rows, open};
    use semctx_index_publication::repository_facts_hash;
    use semctx_index_write::{IndexSnapshot, write_initial_index};
    use serde_json::{Value, json};
    use std::fs;

    const BINDING_KEYS: [&str; 5] = [
        "schema_version",
        "control_index_snapshot_v1",
        "control_observed_hunks_v1",
        "plane_a_index_snapshot_v1",
        "plane_a_unresolved_reference_index_v1",
    ];

    fn fixture() -> Result<(tempfile::TempDir, Value), Failure> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join(".semctx");
        fs::create_dir_all(workspace.join("context-packs"))?;
        fs::write(workspace.join("config.json"), "{}")?;
        let rows = json!({
            "graph": {
                "nodes": [{
                    "id": "repo:example", "kind": "repository", "name": "example",
                    "tags": [], "evidence": [], "metadata": {}
                }],
                "edges": []
            },
            "evidence": [],
            "claims": []
        });
        let mut metadata = serde_json::Map::new();
        for key in BINDING_KEYS {
            metadata.insert(
                key.to_owned(),
                json!(if key == "schema_version" { "1" } else { "{}" }),
            );
        }
        let stored: IndexSnapshot = serde_json::from_value(json!({
            "graph": rows["graph"], "evidence": rows["evidence"], "claims": rows["claims"],
            "metadata": metadata
        }))?;
        write_initial_index(&workspace.join("semctx.db"), &stored)?;
        let projection = json!({
            "metadata": metadata,
            "seal": {"repositoryGraphHash": repository_facts_hash(&rows)?}
        });
        Ok((root, projection))
    }

    #[test]
    fn reads_bound_checkpointed_graph_without_sqlite_side_effects() -> Result<(), Failure> {
        let (root, projection) = fixture()?;
        let database = root.path().join(".semctx/semctx.db");
        let before = fs::read(&database)?;
        bound_rows(open(root.path())?, &projection)?;
        assert_eq!(fs::read(database)?, before);
        for sidecar in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
            assert!(!root.path().join(".semctx").join(sidecar).exists());
        }
        Ok(())
    }

    #[test]
    fn refuses_changed_graph_and_binding_in_real_sqlite() -> Result<(), Failure> {
        let (root, projection) = fixture()?;
        let database = root.path().join(".semctx/semctx.db");
        let db = rusqlite::Connection::open(&database)?;
        db.execute(
            "UPDATE nodes SET name = 'changed' WHERE id = 'repo:example'",
            [],
        )?;
        db.pragma_update(None, "journal_mode", "DELETE")?;
        drop(db);
        let before = fs::read(database)?;
        let graph_error = bound_rows(open(root.path())?, &projection).unwrap_err();
        assert_eq!(
            graph_error.to_string(),
            "persisted repository graph does not match the retained projection"
        );
        let mut changed_binding = projection.clone();
        changed_binding["metadata"]["control_index_snapshot_v1"] = json!("{\"changed\":true}");
        let binding_error = bound_rows(open(root.path())?, &changed_binding).unwrap_err();
        assert_eq!(
            binding_error.to_string(),
            "persisted binding mismatch: control_index_snapshot_v1"
        );
        assert_eq!(fs::read(root.path().join(".semctx/semctx.db"))?, before);
        Ok(())
    }
}
