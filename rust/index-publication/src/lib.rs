#![forbid(unsafe_code)]

use semctx_canonical::canonical_json;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedInputs {
    pub repository_root: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub head_commit: Option<String>,
    pub repository_graph_hash: String,
    pub semantic_model_hash: String,
    pub analysis_input_hash: String,
    pub working_diff_hash: Option<String>,
    pub plane_a_index_snapshot_hash: String,
    pub store_schema_version: u64,
    pub tool_version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedInputs {
    pub schema_version: u8,
    pub captured_at: String,
    pub observed_hunk_index_hash: String,
    pub attestation_set_hash: Option<String>,
    #[serde(flatten)]
    pub inputs: ObservedInputs,
}

#[derive(Deserialize)]
pub struct SealInput {
    pub current: ObservedInputs,
    pub indexed: IndexedInputs,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SealError {
    UnsupportedEvidence,
    Canonical(String),
}

pub fn assemble_seal(input: &SealInput) -> Result<Value, SealError> {
    let current = &input.current;
    let indexed = &input.indexed;
    let prior = &indexed.inputs;
    if indexed.schema_version != 2
        || indexed.captured_at.is_empty()
        || !valid_digest(&indexed.observed_hunk_index_hash)
        || !valid_optional_digest(indexed.attestation_set_hash.as_deref())
        || !supported_inputs(current)
        || !supported_inputs(prior)
    {
        return Err(SealError::UnsupportedEvidence);
    }
    let mut payload = json!({
        "sealSchemaVersion": 1,
        "kind": "control_freshness_seal",
        "algorithm": "sha256-v1",
        "repositoryRoot": current.repository_root,
        "indexedRepositoryRoot": prior.repository_root,
        "headAtCapture": current.head_commit,
        "indexedHeadCommit": prior.head_commit,
        "repositoryGraphHash": current.repository_graph_hash,
        "indexedRepositoryGraphHash": prior.repository_graph_hash,
        "semanticModelHash": current.semantic_model_hash,
        "indexedSemanticModelHash": prior.semantic_model_hash,
        "analysisInputHash": current.analysis_input_hash,
        "indexedAnalysisInputHash": prior.analysis_input_hash,
        "workingDiffHash": current.working_diff_hash,
        "indexedWorkingDiffHash": prior.working_diff_hash,
        "indexedAt": indexed.captured_at,
        "storeSchemaVersion": current.store_schema_version,
        "indexedStoreSchemaVersion": prior.store_schema_version,
        "toolVersion": current.tool_version,
        "indexedToolVersion": prior.tool_version,
        "planeAIndexSnapshotHash": current.plane_a_index_snapshot_hash,
        "indexedPlaneAIndexSnapshotHash": prior.plane_a_index_snapshot_hash,
    });
    let serialized = canonical_json(&payload).map_err(SealError::Canonical)?;
    let mut hash = Sha256::new();
    hash.update(b"semctx:control-freshness-seal:v1\0");
    hash.update(serialized);
    payload["sealHash"] = Value::String(format!("sha256:{:x}", hash.finalize()));
    Ok(payload)
}

fn supported_inputs(inputs: &ObservedInputs) -> bool {
    !inputs.repository_root.is_empty()
        && !inputs.tool_version.is_empty()
        && inputs
            .head_commit
            .as_deref()
            .is_none_or(|head| matches!(head.len(), 40 | 64) && hexadecimal(head))
        && inputs.store_schema_version < (1 << 53)
        && [
            &inputs.repository_graph_hash,
            &inputs.semantic_model_hash,
            &inputs.analysis_input_hash,
            &inputs.plane_a_index_snapshot_hash,
        ]
        .into_iter()
        .all(|digest| valid_digest(digest))
        && valid_optional_digest(inputs.working_diff_hash.as_deref())
}

fn valid_optional_digest(digest: Option<&str>) -> bool {
    digest.is_none_or(valid_digest)
}

fn valid_digest(digest: &str) -> bool {
    digest
        .strip_prefix("sha256:")
        .is_some_and(|body| body.len() == 64 && hexadecimal(body))
}

fn hexadecimal(bytes: &str) -> bool {
    bytes
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

mod git_capture;
mod plane_a;
pub use git_capture::{
    IndexGitState, capture_index_git_state, capture_index_git_state_during_publication,
    capture_index_git_status,
};
mod publication;
pub use plane_a::{
    PlaneAMetadata, prepare_plane_a, prepare_plane_a_with_head, repository_facts_hash,
};
mod semantic_inputs;
#[cfg(unix)]
pub use semantic_inputs::{EmptySemanticRead, TargetSemanticRead};
mod working_diff;
pub use publication::{
    Publication, PublicationGit, PublicationInput, canonical_repository_path, observe_clean_status,
    observe_empty_model, prepare_control_publication, prepare_legacy_excluded_python_publication,
    prepare_markdown_publication, prepare_publication, prepare_setup_publication,
    reconstruct_authored_clean_binding, reconstruct_python_replacement_binding,
};
pub use working_diff::{
    observe_legacy_excluded_python_edit, observe_markdown_publication_git, observe_publication_git,
    observe_setup_publication_git, observe_staged_sql_reconciliation_git,
};
