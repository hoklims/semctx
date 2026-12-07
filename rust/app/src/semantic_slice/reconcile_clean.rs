use std::path::Path;

use semctx_canonical::{canonical_json, digest_canonical};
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
    let edit_id = edit["editId"].as_str()?;
    let command = planning_command(bundle)?;
    if super::plan_change::report(root, &command).as_ref() != Some(bundle) {
        return None;
    }

    let observed_diff = digest_canonical(&json!({
        "domain":"SEMCTX_CANDIDATE_DIFF_V1","changes":[],"observedHunkIds":[],
    }))
    .ok()?;
    let commit = baseline["planningCommit"].as_str()?;
    let indexed: Value =
        serde_json::from_str(observed["indexMetadata"]["control_index_snapshot_v1"].as_str()?)
            .ok()?;
    let graph = &observed["graph"];
    let semantic_nodes: Vec<_> = graph["nodes"]
        .as_array()?
        .iter()
        .filter(|node| !node["appliesAtLevel"].is_null() && !node["category"].is_null())
        .collect();
    let [goal] = semantic_nodes.as_slice() else {
        return None;
    };
    if !graph["refinementRelations"].as_array()?.is_empty()
        || graph["structuralEdges"]
            .as_array()?
            .iter()
            .any(|edge| edge["from"] == goal["id"] && edge["to"] == goal["id"])
    {
        return None;
    }
    let fingerprint = canonical_json(&json!({
        "category":goal["category"],"epistemicStatus":goal["epistemicStatus"],
        "label":goal["label"],"level":goal["appliesAtLevel"],
        "metadata":goal.get("metadata").cloned().unwrap_or_else(||json!({})),
        "sourceKind":goal["sourceKind"],
    }))
    .ok()?;
    let architecture = json!({
        "id":format!("observation:{observed_diff}"),"commit":commit,"capturedAt":indexed["capturedAt"],
        "elements":[{"id":goal["id"],"level":goal["appliesAtLevel"],"category":goal["category"],"fingerprint":fingerprint}],
        "relations":[],
    });
    let candidate_architecture = digest_canonical(&architecture).ok()?;
    let observation = json!({
        "schemaVersion":1,"kind":"observation_analysis","baselineSealHash":baseline["freshnessSealHash"],
        "candidateDiffHash":observed_diff,"analyzerConfigHash":baseline["analyzerConfigHash"],"toolVersion":baseline["toolVersion"],
        "changes":[],"candidateGraphHash":observed["coordinateGraphSeal"],"candidateArchitectureHash":candidate_architecture,
        "completeness":"complete","incompleteReasons":[],
    });
    let analysis_hash = domain_hash("SEMCTX_OBSERVATION_ANALYSIS_V1\0", &observation)?;
    let mut report = json!({
        "schemaVersion":1,"kind":"reconcile_diff","changeSetId":change_set["changeSetId"],
        "changeSetHash":change_set["changeSetHash"],"envelopeId":envelope["envelopeId"],
        "envelopeHash":envelope["envelopeHash"],"planningCommit":commit,"observedCommit":commit,
        "baselineSealHash":baseline["freshnessSealHash"],"observedWorkingDiffHash":observed_diff,
        "terminalStatus":"VIOLATED","primaryReason":"MISSING_PLANNED_EDIT","reasonCodes":["MISSING_PLANNED_EDIT"],
        "requiredPlannedEditIds":[edit_id],"matchedPlannedEdits":[],"missingPlannedEditIds":[edit_id],
        "observedHunkIds":[],"unplannedCoordinateIds":[],"scopeEscapes":[],"invariantDriftIds":[],
        "undeclaredLiftedExpectationIds":[],"requiredTargetElementIds":[],"targetRealizationFindings":[],
        "requiredEvidenceRequirementIds":[],"evidenceEvaluations":[],"certifiedRoundTrips":[],
        "requiredRoundTripExpectationIds":[],"observationAnalysis":{"analysisHash":analysis_hash,"completeness":"complete"},
        "advisoryDiagnostics":[],"secondaryInsufficiencies":[],
    });
    report["reportHash"] = json!(domain_hash("SEMCTX_RECONCILE_DIFF_REPORT_V1\0", &report)?);

    (super::capture(root).as_ref() == Some(&observed)
        && super::plan_change::report(root, &command).as_ref() == Some(bundle))
    .then_some(report)
}

fn domain_hash(domain: &str, value: &Value) -> Option<String> {
    digest_canonical(&json!({"domain":domain,"value":value})).ok()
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
    Some(json!({
        "schemaVersion":1,"taskFrameId":envelope["taskFrameSnapshot"]["taskFrameId"],
        "changeId":envelope["changeId"],"explicitDiscoveries":[discovery],
        "rollbackDescription":change_set["rollbackDescription"],"repositoryEditExpectations":[edit],
    }))
}
