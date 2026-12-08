use std::path::Path;

use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

pub(crate) fn clean_report(root: &Path, bundle: &Value) -> Option<Value> {
    let observed = super::capture(root)?;
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let baseline = &bundle["baseline"];
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    if edit["required"] != true
        || baseline != &observed["baseline"]
        || envelope["coordinateGraphSeal"] != observed["coordinateGraphSeal"]
        || envelope["indexSeal"] != observed["indexSeal"]
    {
        return None;
    }
    let command = planning_command(bundle)?;
    if super::plan_change::report(root, &command).as_ref() != Some(bundle) {
        return None;
    }

    let (_, report, _) =
        crate::semantic_slice::control_profile::clean_observation_bundle(&observed, bundle)?;
    (super::capture(root).as_ref() == Some(&observed)
        && super::plan_change::report(root, &command).as_ref() == Some(bundle))
    .then_some(report)
}

pub(in crate::semantic_slice) fn planning_command(bundle: &Value) -> Option<Value> {
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let [binding] = envelope["resolvedBindings"].as_array()?.as_slice() else {
        return None;
    };
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    let mut discovery = json!({
        "coordinateId":binding["coordinateId"],"repositoryPath":binding["repositoryPath"],
        "scope":binding["scope"],"evidenceId":binding["evidenceId"],
    });
    let provenance = ["static_analysis", "test", "manual_discovery"]
        .into_iter()
        .find(|provenance| {
            digest_canonical(&json!({
                "provenance":"explicit_discovery","coordinateId":binding["coordinateId"],
                "repositoryPath":binding["repositoryPath"],"evidenceId":binding["evidenceId"],
                "evidenceProvenance":provenance,"planningCommit":binding["planningCommit"],
                "graphSeal":binding["graphSeal"],"scope":binding["scope"],
            }))
            .is_ok_and(|hash| {
                hash.get(7..31)
                    .is_some_and(|id| binding["bindingId"] == format!("binding:{id}"))
            })
        })?;
    discovery["evidenceProvenance"] = json!(provenance);
    let mut command = json!({
        "schemaVersion":1,"taskFrameId":envelope["taskFrameSnapshot"]["taskFrameId"],
        "changeId":envelope["changeId"],"explicitDiscoveries":[discovery],
        "rollbackDescription":change_set["rollbackDescription"],"repositoryEditExpectations":[edit],
    });
    if !change_set["semanticExpectations"].as_array()?.is_empty() {
        command["semanticExpectations"] = change_set["semanticExpectations"].clone();
    }
    Some(command)
}
