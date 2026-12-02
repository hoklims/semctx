use super::{Failure, prepare_generation};
use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot, SCHEMA_VERSION};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::Path;
use time::OffsetDateTime;

fn layout(root: &Path, staging: Option<&Path>) -> Result<(), Failure> {
    let workspace = root.join(".semctx");
    if !fs::symlink_metadata(workspace.join("config.json"))?.is_file() {
        return Err("first index requires an ordinary config.json".into());
    }
    for entry in fs::read_dir(workspace)? {
        let entry = entry?;
        if staging.is_some_and(|path| path == entry.path()) {
            continue;
        }
        let name = entry.file_name();
        if name == "config.json" && entry.file_type()?.is_file() {
            continue;
        }
        if name == "context-packs"
            && entry.file_type()?.is_dir()
            && fs::read_dir(entry.path())?.next().is_none()
        {
            continue;
        }
        return Err("first index requires an empty indexed workspace".into());
    }
    Ok(())
}

pub fn index_first(root: &Path, version: &str) -> Result<Value, Failure> {
    if SCHEMA_VERSION != "1" {
        return Err("unsupported SQLite store schema".into());
    }
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let root = anchor.root_path();
    layout(root, None)?;
    let timestamp = OffsetDateTime::now_utc().format(time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    ))?;
    let generation = prepare_generation(root, &timestamp, version)?;
    let rows = &generation.projected["rows"];
    let report = report(rows, &generation.projected["seal"])?;
    let mut snapshot = rows.clone();
    snapshot["metadata"] = generation.projected["metadata"].clone();
    let snapshot: IndexSnapshot = serde_json::from_value(snapshot)?;
    anchor.publish_first_if(&snapshot, |staging| {
        generation.revalidate(root)?;
        layout(root, Some(staging))
    })?;
    Ok(report)
}

fn count_by_kind(entries: &[Value]) -> Result<Map<String, Value>, Failure> {
    let mut counts = Map::new();
    for entry in entries {
        let kind = entry["kind"].as_str().ok_or("missing projected kind")?;
        let count = counts.get(kind).and_then(Value::as_u64).unwrap_or_default();
        counts.insert(kind.to_owned(), json!(count + 1));
    }
    Ok(counts)
}

fn report(rows: &Value, seal: &Value) -> Result<Value, Failure> {
    let nodes = rows["graph"]["nodes"].as_array().ok_or("missing nodes")?;
    let edges = rows["graph"]["edges"].as_array().ok_or("missing edges")?;
    let evidence = rows["evidence"].as_array().ok_or("missing evidence")?;
    let claims = rows["claims"].as_array().ok_or("missing claims")?;
    Ok(json!({
        "indexed":true,"nodes":nodes.len(),"edges":edges.len(),"evidence":evidence.len(),
        "claims":claims.len(),"nodeKinds":count_by_kind(nodes)?,"claimKinds":count_by_kind(claims)?,
        "unresolvedReferences":rows["unresolvedReferences"],"freshnessSeal":seal,
        "parallelism":{"requested":1,"used":1,"mode":"single"},
    }))
}
