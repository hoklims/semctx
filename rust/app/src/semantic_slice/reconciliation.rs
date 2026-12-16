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
    let canonical = semctx_index_publication::canonical_repository_path(root).ok()?;
    let inputs = source_tree::capture(&canonical).ok()?;
    if let Some(active) = &inputs.active
        && scanned_blocks("active-change.sem", active).is_none()
    {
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
    // The SQL-only reader would repeat the full Git observation before
    // rejecting TypeScript. Never use this hint to admit a capture. The
    // general reader still checks the current seal and every input.
    let has_typescript = cfg!(feature = "native-only")
        && semctx_sql_index::legacy_sql_excluded_by_typescript(&canonical);
    if !has_typescript && let Some(binding) = AuthoredSqlBinding::read(root, &inputs, &model) {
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
        if !binding.still_matches(root)
            || source_tree::capture(&canonical).ok().as_ref() != Some(&inputs)
        {
            return None;
        }
        observe_inputs(&binding.capture, &inputs);
        let indexed_metadata = binding.reconstructed.metadata.clone();
        let (rows, seal) = binding.into_facts();
        return assemble_capture(
            &model,
            rows,
            &seal,
            indexed_metadata,
            analyzer_config_hash,
            index_seal,
        );
    }
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(captured) = capture_indexed_clean(&canonical, &inputs, &model, observe_inputs) {
        return Some(captured);
    }
    None
}

fn assemble_capture(
    model: &Value,
    rows: Value,
    seal: &Value,
    indexed_metadata: std::collections::BTreeMap<String, String>,
    analyzer_config_hash: String,
    index_seal: String,
) -> Option<Value> {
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
            "attestationSetHash":indexed_metadata.get("control_index_snapshot_v1")
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .map(|indexed| indexed["attestationSetHash"].clone())
                .unwrap_or(Value::Null),
        },
        "indexSeal":index_seal, "coordinateGraphSeal":graph_seal, "graph":graph, "change":model["changes"][0],
        "indexMetadata":indexed_metadata, "repositoryFacts":rows,
    }))
}

#[cfg(all(feature = "native-only", any(unix, windows)))]
fn capture_indexed_clean(
    root: &Path,
    inputs: &source_tree::ModelInputs,
    model: &Value,
    observe_inputs: impl FnOnce(&Value, &source_tree::ModelInputs),
) -> Option<Value> {
    if !crate::index_repository::has_extractor() {
        return None;
    }
    let config = crate::index_repository::load_config_json(root)?;
    let status = crate::index_repository::mcp_status(root);
    if status["verdict"] != "FRESH" {
        return None;
    }
    let seal = &status["freshnessSeal"];
    let database = root.join(".semctx/semctx.db");
    let generation = semctx_index_write::capture_index_generation(&database).ok()?;
    let metadata = generation.metadata().clone();
    if metadata.contains_key("control_attestation_index_v1") {
        return None;
    }
    let indexed: Value = serde_json::from_str(metadata.get("control_index_snapshot_v1")?).ok()?;
    if indexed["schemaVersion"] != 2
        || !indexed["attestationSetHash"].is_null()
        || indexed["headCommit"] != seal["headAtCapture"]
        || indexed["analysisInputHash"] != seal["analysisInputHash"]
        || indexed["workingDiffHash"] != seal["workingDiffHash"]
        || indexed["semanticModelHash"] != seal["semanticModelHash"]
    {
        return None;
    }
    let raw = generation.raw_repository_rows().ok()?;
    let rows = semctx_index_snapshot::decode_index_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )
    .ok()?;
    let analyzer_config_hash = digest_canonical(&json!({
        "domain": "SEMCTX_ANALYZER_CONFIG_V1",
        "config": config,
    }))
    .ok()?;
    let index_seal = digest_canonical(&json!({
        "domain": "SEMCTX_RECONCILIATION_INDEX_V1",
        "indexedSnapshot": indexed,
    }))
    .ok()?;
    if source_tree::capture(root).ok().as_ref() != Some(inputs) {
        return None;
    }
    observe_inputs(&json!({"config": config, "files": []}), inputs);
    assemble_capture(
        model,
        rows,
        seal,
        metadata,
        analyzer_config_hash,
        index_seal,
    )
}

#[path = "bind_scope.rs"]
pub(crate) mod bind_scope;

#[path = "plan_change.rs"]
pub(crate) mod plan_change;

#[path = "reconcile_clean.rs"]
pub(crate) mod reconcile_clean;

#[cfg(all(
    feature = "native-only",
    any(
        unix,
        all(windows, target_arch = "x86_64"),
        feature = "windows-handoff-explain-preview"
    )
))]
#[path = "reconcile_dirty_inputs.rs"]
pub(in crate::semantic_slice) mod reconcile_dirty_inputs;

#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, target_arch = "x86_64"))
))]
#[path = "reconcile_dirty.rs"]
pub(crate) mod reconcile_dirty;
