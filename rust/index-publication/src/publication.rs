use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use semctx_canonical::canonical_json;
use semctx_observed_diff::observed_index_from_patch;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{IndexedInputs, ObservedInputs, SealError, SealInput, assemble_seal, hexadecimal};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationInput {
    pub captured_at: String,
    pub repository_identity: String,
    pub git_status: Vec<u8>,
    pub repository_graph_hash: String,
    pub analysis_input_hash: String,
    pub tracked_patch: Vec<u8>,
    pub plane_a_index_snapshot_hash: String,
    pub store_schema_version: u64,
    pub tool_version: String,
    pub attestation_absent: bool,
}

pub struct Publication {
    pub metadata: BTreeMap<String, String>,
    pub seal: Value,
}

pub fn observe_empty_model(root: &Path) -> Result<String, SealError> {
    let workspace = root.join(".semctx");
    if !fs::symlink_metadata(&workspace).is_ok_and(|entry| entry.is_dir())
        || !["semantic", "working"].iter().all(|name| {
            fs::symlink_metadata(workspace.join(name))
                .is_err_and(|error| error.kind() == ErrorKind::NotFound)
        })
    {
        return Err(SealError::UnsupportedEvidence);
    }
    domain_hash(
        "semantic-model",
        &json!({ "nodes": [], "changes": [], "refinementRelations": [] }),
    )
}

pub fn observe_clean_status(bytes: &[u8]) -> Result<&str, SealError> {
    let output = std::str::from_utf8(bytes).map_err(|_| SealError::UnsupportedEvidence)?;
    let records = output
        .strip_suffix('\0')
        .ok_or(SealError::UnsupportedEvidence)?;
    let mut fields = records.split('\0');
    let head = fields
        .next()
        .and_then(|field| field.strip_prefix("# branch.oid "))
        .filter(|oid| matches!(oid.len(), 40 | 64) && hexadecimal(oid))
        .ok_or(SealError::UnsupportedEvidence)?;
    if !header(fields.next(), "# branch.head ") {
        return Err(SealError::UnsupportedEvidence);
    }
    match (fields.next(), fields.next(), fields.next()) {
        (None, None, None) => Ok(head),
        (upstream, ahead_behind, None)
            if header(upstream, "# branch.upstream ") && header(ahead_behind, "# branch.ab ") =>
        {
            Ok(head)
        }
        _ => Err(SealError::UnsupportedEvidence),
    }
}

fn header(value: Option<&str>, prefix: &str) -> bool {
    value
        .and_then(|field| field.strip_prefix(prefix))
        .is_some_and(|body| !body.is_empty())
}

fn domain_hash(domain: &str, value: &Value) -> Result<String, SealError> {
    let serialized = canonical_json(value).map_err(SealError::Canonical)?;
    let mut hash = Sha256::new();
    hash.update(format!("semctx:{domain}:v1\0"));
    hash.update(serialized);
    Ok(format!("sha256:{:x}", hash.finalize()))
}

pub fn prepare_publication(root: &Path, input: PublicationInput) -> Result<Publication, SealError> {
    let PublicationInput {
        captured_at,
        repository_identity,
        git_status,
        repository_graph_hash,
        analysis_input_hash,
        tracked_patch,
        plane_a_index_snapshot_hash,
        store_schema_version,
        tool_version,
        attestation_absent,
    } = input;
    if repository_identity.is_empty() || !attestation_absent || !tracked_patch.is_empty() {
        return Err(SealError::UnsupportedEvidence);
    }
    let canonical_root = fs::canonicalize(root).map_err(|_| SealError::UnsupportedEvidence)?;
    if !fs::symlink_metadata(canonical_root.join(".git")).is_ok_and(|entry| entry.is_dir())
        || !fs::symlink_metadata(canonical_root.join(".gitmodules"))
            .is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        return Err(SealError::UnsupportedEvidence);
    }
    let head_commit = observe_clean_status(&git_status)?.to_owned();
    let working_diff_hash = domain_hash("working-diff", &json!({ "entries": [] }))?;
    let semantic_model_hash = observe_empty_model(&canonical_root)?;
    let repository_root = canonical_root
        .to_str()
        .ok_or(SealError::UnsupportedEvidence)?
        .replace('\\', "/");
    let observed_index = observed_index_from_patch(
        &repository_identity,
        Some(&working_diff_hash),
        &tracked_patch,
    )
    .map_err(|_| SealError::UnsupportedEvidence)?;
    let observed_hunk_index_hash = observed_index["indexHash"]
        .as_str()
        .ok_or(SealError::UnsupportedEvidence)?
        .to_owned();
    let control = json!({
        "schemaVersion": 2,
        "capturedAt": captured_at,
        "repositoryRoot": repository_root,
        "headCommit": head_commit,
        "repositoryGraphHash": repository_graph_hash,
        "semanticModelHash": semantic_model_hash,
        "analysisInputHash": analysis_input_hash,
        "workingDiffHash": working_diff_hash,
        "storeSchemaVersion": store_schema_version,
        "toolVersion": tool_version,
        "observedHunkIndexHash": observed_hunk_index_hash,
        "attestationSetHash": null,
        "planeAIndexSnapshotHash": plane_a_index_snapshot_hash,
    });
    let observed = || ObservedInputs {
        repository_root: repository_root.clone(),
        head_commit: head_commit.clone(),
        repository_graph_hash: repository_graph_hash.clone(),
        semantic_model_hash: semantic_model_hash.clone(),
        analysis_input_hash: analysis_input_hash.clone(),
        working_diff_hash: Some(working_diff_hash.clone()),
        plane_a_index_snapshot_hash: plane_a_index_snapshot_hash.clone(),
        store_schema_version,
        tool_version: tool_version.clone(),
    };
    let seal = assemble_seal(&SealInput {
        current: observed(),
        indexed: IndexedInputs {
            schema_version: 2,
            captured_at,
            observed_hunk_index_hash,
            attestation_set_hash: None,
            inputs: observed(),
        },
    })?;
    let metadata = BTreeMap::from([
        ("control_index_snapshot_v1".to_owned(), control.to_string()),
        (
            "control_observed_hunks_v1".to_owned(),
            observed_index.to_string(),
        ),
    ]);
    Ok(Publication { metadata, seal })
}
