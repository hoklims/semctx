use std::path::Path;

use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::handoff_explain::{planning_bundle, receipt};
use super::super::verify::reconciliation::{
    reconcile_dirty::{report_for_single_bound_edit, sealed_dirty_observation},
    reconcile_dirty_inputs::reconstruct_capture_facts,
};

fn domain_hash(domain: &str, value: &Value) -> Option<String> {
    digest_canonical(&json!({"domain":domain,"value":value})).ok()
}

fn direct_hash(domain: &[u8], value: &Value) -> Option<String> {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(canonical_json(value).ok()?.as_bytes());
    Some(format!("sha256:{:x}", hash.finalize()))
}

pub(super) fn completed_record(
    root: &Path,
    request: &Value,
) -> Option<Result<Value, &'static str>> {
    let bundle = &request["planningBundle"];
    let pointer = &request["progress"];
    let change_set = &bundle["semanticChangeSet"];
    let envelope = &bundle["taskEnvelope"];
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    if request["schemaVersion"] != 2
        || request.as_object()?.len() != 3
        || pointer["state"] != "step_completed"
        || pointer.as_object()?.len() != 3
        || envelope["profile"] != "local_patch"
        || change_set["profile"] != "local_patch"
        || envelope["risk"] != "R1"
        || envelope["requiredAltitude"] != 1
        || envelope.get("advisoryTargetRef").is_some()
        || envelope["candidateAnchors"] != json!([])
        || envelope["parentIntentIds"] != json!([])
        || envelope["preservedInvariantIds"] != json!([])
        || envelope["nonGoals"] != json!([])
        || envelope["taskFrameSnapshot"]["mode"] != "bugfix"
        || ["capabilitySignals", "riskSignals", "descriptiveNonGoals"]
            .iter()
            .any(|field| envelope["taskFrameSnapshot"][*field] != json!([]))
        || domain_hash(
            "SEMCTX_TASK_FRAME_SNAPSHOT_V1\0",
            &envelope["taskFrameSnapshot"],
        )? != envelope["taskFrameHash"]
        || envelope["resolvedBindings"][0]["provenance"] != "explicit_discovery"
        || change_set["testReferences"] != json!([])
    {
        return None;
    }
    let [localize, bind, verify] = change_set["refinementSteps"].as_array()?.as_slice() else {
        return None;
    };
    for (order, (phase, step)) in [
        ("localize", localize),
        ("bind_repository", bind),
        ("verify", verify),
    ]
    .into_iter()
    .enumerate()
    {
        let edits = if order == 1 {
            json!([edit["editId"]])
        } else {
            json!([])
        };
        if *step
            != json!({
                "schemaVersion":1,"stepId":format!("refinement:local_patch:0{}:{phase}", order+1),
                "order":order,"fromExpectationIds":[],"toExpectationIds":[],
                "repositoryEditIds":edits,"completionEvidenceRequirementIds":[],
            })
        {
            return None;
        }
    }

    planning_bundle::verify_capture_planning_bindings(bundle).ok()?;
    let snapshot = sealed_dirty_observation(root, bundle)?;
    let report = report_for_single_bound_edit(bundle, &snapshot)?;
    let current = pointer["currentCoordinateId"].as_str()?;
    let Some(node) = snapshot["candidateGraph"]["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["id"] == current)
    else {
        return Some(Err("PROGRESS_COORDINATE_UNKNOWN"));
    };
    let Some(level) = node["appliesAtLevel"].as_u64() else {
        return Some(Err("PROGRESS_COORDINATE_UNMAPPED"));
    };
    let step = pointer["completedRefinementStepId"].as_str()?;
    if step != bind["stepId"] {
        return Some(Err(
            if step == localize["stepId"] || step == verify["stepId"] {
                "PROGRESS_STEP_NOT_COMPLETE"
            } else {
                "PROGRESS_STEP_UNKNOWN"
            },
        ));
    }
    let analysis = &snapshot["sealedAnalysis"];
    let binding = &analysis["hunkBindings"][0];
    if binding["hunkId"] != current
        && !binding["coordinateIds"]
            .as_array()?
            .iter()
            .any(|id| id == current)
    {
        return Some(Err("PROGRESS_COORDINATE_MISMATCH"));
    }
    let mut progress = json!({
        "state":"step_completed","currentCoordinateId":current,"currentAbstractionLevel":level,
        "completedRefinementStep":{"stepId":step,"order":bind["order"]},
        "matchedRepositoryEditIds":bind["repositoryEditIds"],"certifiedExpectationIds":[],
        "satisfiedEvidenceRequirementIds":[],
    });
    progress["progressHash"] = json!(direct_hash(
        b"SEMCTX_CONTROL_HANDOFF_PROGRESS_V2\0",
        &progress
    )?);
    let descriptive = receipt::descriptive_step_ids(change_set)?;
    let mut capsule = json!({
        "schemaVersion":2,"kind":"control_handoff_capsule","executionAuthority":"none",
        "enforcementMode":"shadow","blockingEnabled":false,"sourceContentCollected":false,
        "planningBundleId":bundle["bundleId"],"planningBundleHash":bundle["bundleHash"],
        "envelopeId":envelope["envelopeId"],"envelopeHash":envelope["envelopeHash"],
        "changeSetId":change_set["changeSetId"],"changeSetHash":change_set["changeSetHash"],
        "planningCommit":bundle["planningCommit"],"descriptiveRefinementStepIds":descriptive,"progress":progress,
        "seals":{
            "coordinateGraphSeal":envelope["coordinateGraphSeal"],"indexSeal":envelope["indexSeal"],
            "baselineFreshnessSeal":envelope["baselineFreshnessSeal"],"reconciliationReportHash":report["reportHash"],
            "reconciliationAnalysisHash":analysis["analysisHash"],"observationAnalysisHash":report["observationAnalysis"]["analysisHash"],
        },
        "repositoryIdentity":snapshot["repositoryIdentity"],"observedCommit":report["observedCommit"],
        "observedWorkingDiffHash":report["observedWorkingDiffHash"],
        "reconciliationTerminalStatus":report["terminalStatus"],"reconciliationReasonCodes":report["reasonCodes"],
        "touchedCoordinateIds":binding["coordinateIds"],"unmappedObservedHunkIds":[],"proofsObtained":[],
        "nextValidTransition":{"kind":"verify_change"},
    });
    capsule["capsuleHash"] = json!(direct_hash(
        b"SEMCTX_CONTROL_HANDOFF_CAPSULE_V2\0",
        &capsule
    )?);
    let record = json!({"schemaVersion":2,"kind":"control_handoff_record","request":request,"capsule":capsule});
    Some(Ok(json!({
        "record":record,"report":report,"stateToken":snapshot["stateToken"],
    })))
}

fn current_state_token(root: &Path) -> Option<String> {
    let fresh = reconstruct_capture_facts(root)?;
    digest_canonical(
        &json!({"domain":"SEMCTX_RECONCILIATION_STATE_V1","capture":fresh["stateCapture"]}),
    )
    .ok()
}

pub(super) fn stable_record(root: &Path, expected_token: &str) -> Result<(), &'static str> {
    (current_state_token(root).as_deref() == Some(expected_token))
        .then_some(())
        .ok_or("CAPTURE_STATE_CHANGED")
}
