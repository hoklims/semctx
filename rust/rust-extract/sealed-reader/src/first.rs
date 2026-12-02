use super::{Failure, prepare_generation};
#[cfg(unix)]
use super::{PreparedGeneration, capture_empty_recovery_inputs, persisted};
use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot, SCHEMA_VERSION};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::Path;
use time::OffsetDateTime;

#[cfg(windows)]
fn ordinary(entry: &fs::DirEntry) -> std::io::Result<bool> {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    Ok(entry.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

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
        #[cfg(windows)]
        if !ordinary(&entry)? {
            return Err("first index requires ordinary workspace entries".into());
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

struct FirstIndex {
    #[cfg(unix)]
    anchor: FirstIndexWorkspace,
    #[cfg(unix)]
    generation: PreparedGeneration,
    #[cfg(unix)]
    timestamp: String,
    payload: Value,
}

fn publish_index(root: &Path, version: &str) -> Result<FirstIndex, Failure> {
    if SCHEMA_VERSION != "1" {
        return Err("unsupported SQLite store schema".into());
    }
    let anchor = FirstIndexWorkspace::from_root(root)?;
    layout(anchor.root_path(), None)?;
    #[cfg(unix)]
    let root = anchor.root_path();
    #[cfg(windows)]
    let canonical_root = semctx_index_publication::canonical_repository_path(anchor.root_path())?;
    #[cfg(windows)]
    let root = canonical_root.as_path();
    let timestamp = OffsetDateTime::now_utc().format(time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    ))?;
    let generation = prepare_generation(root, &timestamp, version)?;
    let rows = &generation.projected["rows"];
    let payload = report(rows, &generation.projected["seal"])?;
    let mut snapshot = rows.clone();
    snapshot["metadata"] = generation.projected["metadata"].clone();
    let snapshot: IndexSnapshot = serde_json::from_value(snapshot)?;
    anchor.publish_first_if(&snapshot, |staging| {
        generation.revalidate(root)?;
        layout(anchor.root_path(), Some(staging))
    })?;
    Ok(FirstIndex {
        #[cfg(unix)]
        anchor,
        #[cfg(unix)]
        generation,
        #[cfg(unix)]
        timestamp,
        payload,
    })
}

pub fn index_first(root: &Path, version: &str) -> Result<Value, Failure> {
    Ok(publish_index(root, version)?.payload)
}

#[cfg(unix)]
pub fn index_first_record(root: &Path, version: &str) -> Result<Value, Failure> {
    let mut index = publish_index(root, version)?;
    let report = verify_and_record(&index)
        .map_err(|error| format!("index rebuilt but evidence was not recorded: {error}"))?;
    index.payload["verification"] = json!({"recorded":true,"report":report});
    Ok(index.payload)
}

#[cfg(unix)]
fn verify_and_record(index: &FirstIndex) -> Result<Value, Failure> {
    let root = index.anchor.root_path();
    let generation = &index.generation;
    let database = root.join(".semctx/semctx.db");
    generation.revalidate(root)?;
    layout(root, Some(&database))?;
    let rows = persisted::bound_rows(persisted::open(root)?, &generation.projected)?;
    let source_before = generation.git.state();
    let head = source_before["headCommit"]
        .as_str()
        .ok_or("missing verified head")?;
    let analyzed = semctx_git_observation::git_object_output(
        root,
        &[
            "-c",
            "core.fsmonitor=false",
            "-c",
            "diff.autoRefreshIndex=false",
            "diff",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            head,
            "--",
        ],
        1024 * 1024,
    )?;
    if !analyzed.status.success() || !analyzed.stderr.is_empty() || !analyzed.stdout.is_empty() {
        return Err("unsupported nonempty or unbound verification diff".into());
    }
    let source =
        semctx_verification_state_native::fingerprint_verification_source(head, &analyzed.stdout);
    if generation.projected["rows"]["unresolvedReferences"] != json!([]) {
        return Err("unsupported authored reference scope".into());
    }
    let lifecycle = capture_empty_recovery_inputs(root)?;
    let report = semctx_verify_diff::compute_globs_v2_clean_diff(
        &analyzed.stdout,
        &rows,
        &generation.config,
    )?;
    let after = semctx_verification_state_native::capture_clean_git_state(root)?;
    generation.revalidate(root)?;
    if capture_empty_recovery_inputs(root)? != lifecycle {
        return Err("semantic inputs changed during verification".into());
    }
    layout(root, Some(&database))?;
    persisted::bound_rows(persisted::open(root)?, &generation.projected)?;
    let state = json!({
        "before":source_before,"after":after,"analyzedSourceHash":source,"recordedAt":index.timestamp,
        "verdict":report["verdict"]
    });
    let workspace = index.anchor.current_workspace()?;
    semctx_verification_state_native::publish_first_in_workspace(workspace, &state.to_string())?;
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
