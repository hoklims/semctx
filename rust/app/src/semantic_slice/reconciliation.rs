use std::path::Path;

use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

use super::super::{declaration, scanned_blocks, source_tree, trace, values};
use super::AuthoredSqlBinding;

pub(in crate::semantic_slice) fn capture(root: &Path) -> Option<Value> {
    capture_with_inputs(root, |_, _| {})
}

pub(in crate::semantic_slice) fn capture_with_inputs(
    root: &Path,
    observe_inputs: impl FnOnce(&Value, &source_tree::ModelInputs),
) -> Option<Value> {
    let inputs = source_tree::capture(root).ok()?;
    if inputs.active.is_some() {
        return None;
    }
    let mut goal = None;
    let mut change = None;
    for (file, document) in &inputs.versioned {
        for mut block in scanned_blocks(file, document)? {
            match block["kind"].as_str()? {
                "goal" if goal.is_none() => goal = Some(trace::leveled_goal(&mut block, file)?),
                "change" if change.is_none() => {
                    let parsed = declaration(&block, file)?;
                    if parsed["lifecycle"] != "draft"
                        || [
                            "serves",
                            "preserves",
                            "requiresEvidence",
                            "openUnknowns",
                            "repositoryLinks",
                            "tags",
                        ]
                        .iter()
                        .any(|key| values(&parsed, key).next().is_some())
                    {
                        return None;
                    }
                    change = Some(parsed);
                }
                _ => return None,
            }
        }
    }
    let model = json!({"nodes":[goal?],"changes":[change?],"refinementRelations":[]});
    let binding = AuthoredSqlBinding::read(root, &inputs, &model)?;
    let raw = binding
        .reconstructed
        .metadata
        .get("control_index_snapshot_v1")?;
    let indexed: Value = serde_json::from_str(raw).ok()?;
    if indexed["schemaVersion"] != 2 || !indexed["attestationSetHash"].is_null() {
        return None;
    }
    let analyzer_config_hash = digest_canonical(&json!({
        "domain":"SEMCTX_ANALYZER_CONFIG_V1", "config":binding.capture["config"],
    }))
    .ok()?;
    let index_seal = digest_canonical(&json!({
        "domain":"SEMCTX_RECONCILIATION_INDEX_V1", "indexedSnapshot":indexed,
    }))
    .ok()?;
    if !binding.still_matches(root) || source_tree::capture(root).ok().as_ref() != Some(&inputs) {
        return None;
    }
    observe_inputs(&binding.capture, &inputs);
    let indexed_metadata = binding.reconstructed.metadata.clone();
    let (rows, seal) = binding.into_facts();
    let mut graph = crate::mcp_dispatch::control_graph::project(&rows, Some(&model["nodes"][0]))?;
    graph["unsupported"] = json!([{
        "plane":"semantic", "sourceId": model["changes"][0]["id"],
        "sourceKind":"change", "reason":"control_support_artifact",
    }]);
    let graph_seal = digest_canonical(&graph).ok()?;
    Some(json!({
        "baseline": {
            "schemaVersion":1,"kind":"workspace_baseline",
            "planningCommit":seal["headAtCapture"],"cleanliness":"FRESH",
            "freshnessSealHash":seal["sealHash"],"workingDiffHash":seal["workingDiffHash"],
            "semanticModelHash":seal["semanticModelHash"],"analyzerConfigHash":analyzer_config_hash,
            "toolVersion":seal["toolVersion"],"storeSchemaVersion":seal["storeSchemaVersion"],
            "attestationSetHash":indexed["attestationSetHash"],
        },
        "indexSeal":index_seal, "coordinateGraphSeal":graph_seal, "graph":graph, "change":model["changes"][0],
        "indexMetadata":indexed_metadata, "repositoryFacts":rows,
    }))
}

#[path = "bind_scope.rs"]
pub(crate) mod bind_scope;

#[path = "plan_change.rs"]
pub(crate) mod plan_change;

#[path = "reconcile_clean.rs"]
pub(crate) mod reconcile_clean;

#[cfg(all(
    feature = "native-only",
    any(unix, feature = "windows-handoff-explain-preview")
))]
#[path = "reconcile_dirty_inputs.rs"]
pub(in crate::semantic_slice) mod reconcile_dirty_inputs;

#[cfg(all(unix, feature = "native-only"))]
#[path = "reconcile_dirty.rs"]
pub(crate) mod reconcile_dirty;
