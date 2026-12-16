//! Read-only diagnostics for unrecorded v1 SQL indexes after a tracked edit.
use super::{IndexHealthSnapshot, IndexedInputs, Path, Value, digest_canonical, json};
use crate::index_read::{CLEAN_WORKING_DIFF, optional_baseline};
use semctx_index_publication::IndexGitState;

pub(super) fn scope(
    root: &Path,
    config: &Value,
    git: &IndexGitState,
    snapshot: &IndexHealthSnapshot,
    indexed: &IndexedInputs,
) -> Option<Vec<String>> {
    let stored = &indexed.inputs;
    if config["version"] != 1
        || git.tracked_patch.is_empty()
        || git.head_commit.is_none()
        || git.head_commit != stored.head_commit
        || stored.working_diff_hash.as_deref() != Some(CLEAN_WORKING_DIFF)
        || git.working_diff_hash.as_deref()? == CLEAN_WORKING_DIFF
        || stored.repository_root != root.to_str()?.replace('\\', "/")
        || indexed.attestation_set_hash.is_some()
    {
        return None;
    }
    // The caller already checked the control and Plane A bindings.
    let plane: Value = serde_json::from_str(snapshot.plane_a_index_snapshot.as_deref()?).ok()?;
    let sidecar = &plane["sidecar"];
    let paths = sidecar["scope"]["selectedPaths"].as_array()?;
    let ledger = sidecar["discoveryLedger"].as_array()?;
    if paths.is_empty()
        || paths.len() != ledger.len()
        || sidecar["producerConfigurationDigest"] != digest_canonical(config).ok()?
        || sidecar["scope"]["selectedPathSetDigest"]
            != digest_canonical(&sidecar["scope"]["selectedPaths"]).ok()?
        || plane["repositoryGraphHash"] != stored.repository_graph_hash
        || optional_baseline(root).ok()?.is_some()
    {
        return None;
    }
    paths
        .iter()
        .zip(ledger)
        .map(|(path, entry)| {
            let path = path.as_str()?;
            (path.ends_with(".sql")
                && entry["candidateIdentity"] == format!("sql:{path}")
                && entry["selectionDecision"] == "selected"
                && entry["analysisOutcome"] == "analyzed"
                && entry["scope"]["language"] == "sql"
                && entry["scope"]["selectedPaths"] == json!([path]))
            .then(|| path.to_owned())
        })
        .collect()
}

pub(super) fn observe(root: &Path, config: &Value, paths: &[String]) -> Result<String, String> {
    let hash = semctx_sql_index::observe_sql_v1_input_hash(root, config, paths)
        .map_err(|error| error.to_string())?;
    if optional_baseline(root)
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Err("verification baseline changed during SQL observation".into());
    }
    Ok(hash)
}
