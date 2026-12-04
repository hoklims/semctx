use std::path::Path;

use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};

pub(super) fn observe(root: &Path, bundle: &Value) -> Option<Value> {
    let capture = super::super::verify::reconciliation::capture(root)?;
    let baseline = &capture["baseline"];
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let [expectation] = change_set["semanticExpectations"].as_array()?.as_slice() else {
        return None;
    };
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    if bundle["baseline"] != *baseline
        || bundle["planningCommit"] != baseline["planningCommit"]
        || envelope["coordinateGraphSeal"] != capture["coordinateGraphSeal"]
        || envelope["indexSeal"] != capture["indexSeal"]
        || envelope["changeId"] != capture["change"]["id"]
        || bundle.get("acceptedTargetBinding").is_some()
        || change_set["proofObligationIds"] != json!([])
        || change_set["acceptanceEvidenceIds"] != json!([])
        || expectation["acceptanceEvidenceIds"] != json!([])
        || expectation["kind"] != "goal"
        || expectation["required"] != true
        || edit["acceptanceEvidenceIds"] != json!([])
        || edit["kind"] != "modify"
        || edit["required"] != true
        || edit["expectedLiftedExpectationIds"] != json!([expectation["expectationId"]])
    {
        return None;
    }
    let indexed: Value =
        serde_json::from_str(capture["indexMetadata"]["control_index_snapshot_v1"].as_str()?)
            .ok()?;
    let graph = &capture["graph"];
    let nodes = graph["nodes"]
        .as_array()?
        .iter()
        .filter(|node| {
            !node["appliesAtLevel"].is_null()
                && !node["category"].is_null()
                && !node["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("sha256:"))
        })
        .collect::<Vec<_>>();
    let [goal] = nodes.as_slice() else {
        return None;
    };
    if goal["id"] != format!("semantic:{}", expectation["subjectId"].as_str()?)
        || goal["appliesAtLevel"] != expectation["level"]
        || !graph["refinementRelations"].as_array()?.is_empty()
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
    let diff = digest_canonical(
        &json!({"domain":"SEMCTX_CANDIDATE_DIFF_V1","changes":[],"observedHunkIds":[]}),
    )
    .ok()?;
    let graph_seal = capture["coordinateGraphSeal"].as_str()?;
    let commit = bundle["planningCommit"].as_str()?;
    let baseline_id = format!("baseline:{graph_seal}");
    let candidate_id = format!("observation:{diff}");
    let architecture = |id: &str, commit: &str| {
        digest_canonical(&json!({
        "id":id,"commit":commit,"capturedAt":indexed["capturedAt"],"relations":[],
        "elements":[{"id":goal["id"],"level":goal["appliesAtLevel"],"category":goal["category"],"fingerprint":fingerprint}],
    })).ok()
    };
    let baseline_architecture = architecture(&baseline_id, &format!("git:{commit}"))?;
    let candidate_architecture = architecture(&candidate_id, commit)?;
    let delta = json!({
        "currentSnapshotId":baseline_id,"targetSnapshotId":candidate_id,
        "added":[],"removed":[],"changed":[],"addedRelations":[],"removedRelations":[],
        "changedRelations":[],"changedInvariantIds":[],
    });
    let mut observation = json!({
        "schemaVersion":1,"kind":"observation_analysis","baselineSealHash":baseline["freshnessSealHash"],
        "candidateDiffHash":diff,"analyzerConfigHash":baseline["analyzerConfigHash"],"toolVersion":baseline["toolVersion"],
        "changes":[],"candidateGraphHash":graph_seal,"candidateArchitectureHash":candidate_architecture,
        "completeness":"complete","incompleteReasons":[],
    });
    observation["analysisHash"] = json!(hash("SEMCTX_OBSERVATION_ANALYSIS_V1\0", &observation)?);
    let mut analysis = json!({
        "schemaVersion":1,"kind":"reconciliation_analysis","executionAuthority":"none",
        "planningBundleHash":bundle["bundleHash"],"planningCommit":commit,"observedDiffHash":diff,
        "observationAnalysis":observation,"candidateGraphHash":graph_seal,
        "baselineArchitectureHash":baseline_architecture,"candidateArchitectureHash":candidate_architecture,
        "architectureDeltaHash":hash("SEMCTX_RECONCILIATION_ARCHITECTURE_DELTA_V1\0",&delta)?,
        "architectureDelta":delta,"observedHunks":[],"hunkBindings":[],"liftedImpacts":[],
        "evidenceInputs":[],"evidenceEvaluations":[],"roundTripCoverages":[],
        "traversalBudgetExhausted":false,"advisoryDiagnostics":[],
    });
    analysis["analysisHash"] = json!(hash("SEMCTX_RECONCILIATION_ANALYSIS_V1\0", &analysis)?);
    (super::super::verify::reconciliation::capture(root).as_ref() == Some(&capture))
        .then_some(analysis)
}

fn hash(domain: &str, value: &Value) -> Option<String> {
    digest_canonical(&json!({"domain":domain,"value":value})).ok()
}
