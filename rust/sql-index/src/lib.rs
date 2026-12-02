mod acquire;
mod facts;
mod identity;
mod prototype;
mod publication_metadata;
mod sidecar;
mod snapshot;

use semctx_index_publication::{PublicationInput, observe_clean_status, prepare_publication};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

pub use acquire::capture;
pub use prototype::run_prototype;
pub use publication_metadata::repository_facts_hash;

pub struct PreparedIndex {
    pub rows: Value,
    pub metadata: BTreeMap<String, String>,
    pub seal: Value,
}

pub fn analysis_input_hash(capture: &Value) -> Result<String, Box<dyn std::error::Error>> {
    let files: Vec<sidecar::SourceInput> = serde_json::from_value(capture["files"].clone())?;
    publication_metadata::hash_analysis_capture(&capture["config"], &files)
}

pub fn prepare_index(
    root: &Path,
    capture: &Value,
    captured_at: &str,
    tool_version: &str,
) -> Result<PreparedIndex, Box<dyn std::error::Error>> {
    acquire::require_empty_workspace_projection(root, root)?;
    let repository_root = capture["config"]["repositoryRoot"]
        .as_str()
        .ok_or("missing repository root")?;
    let leaf = Path::new(repository_root)
        .file_name()
        .and_then(|part| part.to_str())
        .ok_or("invalid repository root")?;
    let files = capture["files"].as_array().ok_or("missing SQL files")?;
    if files.is_empty() {
        return Err("expected at least one migration".into());
    }
    let files = files.iter().map(|file| {
        Ok((
            file["relPath"]
                .as_str()
                .ok_or(facts::Refusal::Unsupported)?,
            file["content"]
                .as_str()
                .ok_or(facts::Refusal::Unsupported)?
                .to_owned(),
        ))
    });
    let facts = facts::extract(leaf, files).map_err(|error| match error {
        facts::Refusal::Conflict(id) => format!("conflicting SQL fact: {id}"),
        facts::Refusal::Unsupported => "unsupported SQL files".to_owned(),
        facts::Refusal::File(error) => error.to_string(),
    })?;
    let rows = snapshot::assemble(repository_root, serde_json::from_value(facts.clone())?)?;
    let git_status: Vec<u8> = serde_json::from_value(capture["gitStatus"].clone())?;
    let head_commit = observe_clean_status(&git_status).map_err(|_| "unsupported Git status")?;
    let repository_identity = capture["repositoryIdentity"]
        .as_str()
        .ok_or("missing repository identity")?;
    let workspace = json!({
        "schemaVersion": 1, "repositoryId": format!("repo:{}", identity::slugify(leaf)),
        "nodes": [], "edges": [], "candidates": [], "diagnostics": []
    });
    let mut metadata_capture = capture.clone();
    for (key, value) in [
        ("paths", facts["paths"].clone()),
        ("facts", facts["facts"].clone()),
        ("rows", rows.clone()),
        ("workspace", workspace),
        ("capturedAt", json!(captured_at)),
        ("headCommit", json!(head_commit)),
    ] {
        metadata_capture[key] = value;
    }
    let generated = publication_metadata::build(serde_json::from_value(metadata_capture)?)?;
    let publication = prepare_publication(
        root,
        PublicationInput {
            captured_at: captured_at.to_owned(),
            repository_identity: repository_identity.to_owned(),
            git_status,
            repository_graph_hash: string_field(&generated, "repositoryGraphHash")?,
            analysis_input_hash: string_field(&generated, "analysisInputHash")?,
            tracked_patch: serde_json::from_value(capture["trackedPatch"].clone())?,
            plane_a_index_snapshot_hash: string_field(&generated, "planeAIndexSnapshotHash")?,
            store_schema_version: semctx_index_write::SCHEMA_VERSION.parse()?,
            tool_version: tool_version.to_owned(),
            attestation_absent: true,
        },
    )
    .map_err(|_| "unsupported index publication inputs")?;
    let mut metadata: BTreeMap<String, String> =
        serde_json::from_value(generated["metadata"].clone())?;
    metadata.extend(publication.metadata);
    Ok(PreparedIndex {
        rows,
        metadata,
        seal: publication.seal,
    })
}

fn string_field(value: &Value, key: &str) -> Result<String, Box<dyn std::error::Error>> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("missing {key}").into())
}
