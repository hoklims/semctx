use std::path::Path;

use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

pub(crate) fn report(root: &Path, command: &Value) -> Option<Value> {
    let rollback = command["rollbackDescription"]
        .as_str()
        .filter(|text| !text.is_empty())?;
    if command.as_object()?.keys().any(|key| {
        !matches!(
            key.as_str(),
            "schemaVersion"
                | "taskFrameId"
                | "changeId"
                | "explicitDiscoveries"
                | "rollbackDescription"
                | "repositoryEditExpectations"
        )
    }) {
        return None;
    }
    let edits = command
        .get("repositoryEditExpectations")
        .map(Value::as_array);
    let edits = match edits {
        Some(Some(edits)) => edits.as_slice(),
        None => &[],
        _ => return None,
    };
    let mut bind = command.as_object()?.clone();
    bind.shift_remove("rollbackDescription");
    bind.shift_remove("repositoryEditExpectations");
    let prepared = super::bind_scope::worker_report(root, &Value::Object(bind))?;
    if prepared["readinessError"] == "INTERNAL_ERROR" {
        return Some(prepared);
    }
    let [edit] = edits else {
        return edits.is_empty().then(internal);
    };
    let envelope = &prepared["envelope"];
    let baseline = &prepared["baseline"];
    let binding = &envelope["resolvedBindings"][0];
    if edit.as_object()?.len() != 8
        || edit["schemaVersion"].as_f64() != Some(1.0)
        || edit["kind"] != "modify"
        || !edit["required"].is_boolean()
        || edit["expectedLiftedExpectationIds"] != json!([])
        || edit["acceptanceEvidenceIds"] != json!([])
    {
        return None;
    }
    let edit_id = edit["editId"].as_str().filter(|text| !text.is_empty())?;
    if edit["path"] != binding["repositoryPath"]
        || edit["coordinateIds"] != json!([binding["coordinateId"]])
    {
        return Some(internal());
    }
    if edit["required"] == false {
        return Some(internal());
    }
    let steps = local_patch_steps(edit_id);
    let mut change_set = json!({
        "schemaVersion":1,"kind":"semantic_change_set","executionAuthority":"none",
        "envelopeId":envelope["envelopeId"],"envelopeHash":envelope["envelopeHash"],
        "planningCommit":envelope["planningCommit"],"profile":"local_patch",
        "declaredReconciliationScope":envelope["declaredReconciliationScope"],
        "refinementSteps":steps,"semanticExpectations":[],"repositoryEditExpectations":[edit],
        "rollbackDescription":rollback,"testReferences":[],"acceptanceEvidenceIds":[],"proofObligationIds":[],
    });
    let change_set_id = short_id("change-set", &change_set)?;
    change_set["changeSetId"] = json!(change_set_id);
    let change_set_hash = domain_hash("SEMCTX_SEMANTIC_CHANGE_SET_V1\0", &change_set)?;
    change_set["changeSetHash"] = json!(change_set_hash);
    let bundle_id = short_id(
        "planning-bundle",
        &json!({
            "envelopeHash":envelope["envelopeHash"],"changeSetHash":change_set_hash,"baseline":baseline
        }),
    )?;
    let mut bundle = json!({
        "schemaVersion":1,"kind":"planning_bundle","executionAuthority":"none","bundleId":bundle_id,
        "planningCommit":envelope["planningCommit"],"taskEnvelope":envelope,
        "semanticChangeSet":change_set,"baseline":baseline,
    });
    bundle["bundleHash"] = json!(domain_hash("SEMCTX_PLANNING_BUNDLE_V1\0", &bundle)?);
    Some(bundle)
}

pub(crate) fn local_patch_steps(edit_id: &str) -> Vec<Value> {
    ["localize", "bind_repository", "verify"]
        .into_iter()
        .enumerate()
        .map(|(index, phase)| {
            json!({"schemaVersion":1,"stepId":format!("refinement:local_patch:0{}:{phase}",index+1),
                "order":index,"fromExpectationIds":[],"toExpectationIds":[],
                "repositoryEditIds":if phase == "bind_repository" {vec![edit_id]} else {vec![]},
                "completionEvidenceRequirementIds":[]})
        })
        .collect()
}

fn domain_hash(domain: &str, value: &Value) -> Option<String> {
    digest_canonical(&json!({"domain":domain,"value":value})).ok()
}

fn short_id(kind: &str, value: &Value) -> Option<String> {
    let digest = digest_canonical(value).ok()?;
    Some(format!("{kind}:{}", digest.get(7..31)?))
}

fn internal() -> Value {
    json!({"readinessError":"INTERNAL_ERROR"})
}
