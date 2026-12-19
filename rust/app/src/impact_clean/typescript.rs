//! Bound impact for ordinary TypeScript indexes. Only the indexed head has
//! declaration coordinates. A working tree with its own delta needs a
//! different proof, as does a change to an executable statement.
use super::{IndexInputs, Source, baseline, empty_impact_report, semantic_input_hash};
use crate::index_repository;
use crate::verify_clean::range::{observe_impact, require_local_history};
use semctx_canonical::digest_canonical;
use semctx_index_publication::{
    canonical_repository_path, observe_empty_model, repository_facts_hash,
};
use semctx_index_snapshot::{
    IndexHealthSnapshot, decode_repository_facts, read_checkpointed_index_health_snapshot,
};
use semctx_verification_state_native::capture_clean_git_state;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

mod declarations;
mod modules;
mod projection;

#[derive(PartialEq)]
struct Inputs {
    snapshot: IndexHealthSnapshot,
    config: Value,
    model: String,
    git: Value,
}

impl Inputs {
    fn capture(root: &Path) -> Option<Self> {
        let config = index_repository::load_config_json(root)?;
        if config["version"] != 1 || baseline(root)?.is_some() {
            return None;
        }
        Some(Self {
            config,
            snapshot: read_checkpointed_index_health_snapshot(root).ok()?,
            model: observe_empty_model(root).ok()?,
            git: capture_clean_git_state(root).ok()?,
        })
    }

    fn bind(
        &self,
        plane: &Value,
        facts: &Value,
        head: &str,
        config_hash: &str,
    ) -> Option<IndexInputs> {
        let control = self.snapshot.control_index_snapshot.as_ref()?;
        let indexed: Value = serde_json::from_str(control).ok()?;
        let hash = repository_facts_hash(facts).ok()?;
        if indexed["headCommit"] != head
            || indexed["workingDiffHash"] != crate::index_v2_shared::CLEAN_WORKING_DIFF
            || indexed["semanticModelHash"] != self.model
            || indexed["repositoryGraphHash"] != hash
            || plane["repositoryGraphHash"] != hash
            || !indexed["attestationSetHash"].is_null()
            || plane["sidecar"]["producerConfigurationDigest"] != config_hash
            || plane["workspace"]["nodes"] != json!([])
            || plane["workspace"]["edges"] != json!([])
        {
            return None;
        }
        Some(IndexInputs {
            snapshot: digest_canonical(&Value::String(control.clone())).ok()?,
            control: indexed,
            facts: hash,
            plane: None,
        })
    }
}

// Health re-observes live sources and Git, validates the sidecar, and
// compares it to this compiler's capabilities. Never infer freshness
// from a stored snapshot or from the position of a hunk alone.
fn require_health(health: &Value, plane: &Value, modules: &BTreeSet<&str>) -> Option<()> {
    if health["binding"]["status"] != "valid"
        || health["binding"]["sidecarDigest"] != plane["sidecarDigest"]
        || health["binding"]["workspaceDigest"] != plane["workspaceDigest"]
        || health["freshness"]["verdict"] != "FRESH"
        || health["freshness"]["canRunHighRiskControl"] != true
        || health["capturedAt"] != plane["capturedAt"]
        || !matches!(
            health["coverage"]["status"].as_str(),
            Some("complete" | "partial")
        )
    {
        return None;
    }
    let mut selected = BTreeSet::new();
    for row in health["candidates"]
        .as_array()?
        .iter()
        .filter(|row| row["selectionDecision"] == "selected")
    {
        if row["language"] != "typescript"
            || row["analysisOutcome"] != "analyzed"
            || row["analysisReasons"] != json!([])
            || !selected.insert(row["path"].as_str()?)
        {
            return None;
        }
    }
    (!selected.is_empty() && &selected == modules).then_some(())
}

pub(super) fn observe(root: &Path, source: &Source<'_>) -> Option<Value> {
    let root = canonical_repository_path(root).ok()?;
    if !index_repository::has_extractor() {
        return None;
    }
    let before = Inputs::capture(&root)?;
    let head = before.git["headCommit"].as_str()?;
    let plane: Value =
        serde_json::from_str(before.snapshot.plane_a_index_snapshot.as_ref()?).ok()?;
    let rows = decode_repository_facts(before.snapshot.clone()).ok()?;
    let graph = &rows["graph"];
    let config_hash = digest_canonical(&before.config).ok()?;
    let index = before.bind(&plane, &rows, head, &config_hash)?;
    let range = match source.base {
        Some(base) => {
            require_local_history(&root)?;
            let range = observe_impact(&root, base, source.head)?.ok()?;
            if range.head != head {
                return None;
            }
            Some(range)
        }
        None if source.is_same_commit(head) => None,
        None => return None,
    };
    let patch = range.as_ref().map_or(&[][..], |r| r.diff.as_slice());
    let mut report = empty_impact_report(
        source,
        head,
        &format!("sha256:{:x}", Sha256::digest(patch)),
        index,
        &config_hash,
        &semantic_input_hash(&before.model, None, "missing")?,
    );
    let paths = projection::modules(graph)?;
    let tracked = modules::tracked(&root, head, &paths)?;
    if let Some(range) = &range {
        report["subject"]["mergeBaseOid"] = json!(range.merge_base);
        if !patch.is_empty() {
            let change = declarations::changes(&root, range)?;
            modules::require_static_links(&root, &tracked, graph)?;
            projection::apply(&mut report, graph, &change)?;
        }
    }
    let health = index_repository::health::observe(&root).ok()?;
    require_health(&health, &plane, &paths)?;
    if let Some(range) = &range {
        if observe_impact(&root, source.base?, source.head)?.ok()? != *range {
            return None;
        }
        require_local_history(&root)?;
    }
    if before != Inputs::capture(&root)? {
        return None;
    }
    report["analysis"]["binding"]["freshness"]["reasons"] = health["freshness"]["reasons"].clone();
    Some(report)
}
