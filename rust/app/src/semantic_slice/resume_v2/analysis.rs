use std::path::Path;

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
        || !matches!(
            expectation["kind"].as_str(),
            Some("goal" | "behavior" | "capability" | "contract" | "invariant" | "target_element")
        )
        || expectation["required"] != true
        || edit["acceptanceEvidenceIds"] != json!([])
        || edit["kind"] != "modify"
        || edit["required"] != true
        || edit["expectedLiftedExpectationIds"] != json!([expectation["expectationId"]])
    {
        return None;
    }
    let goal_id = format!("semantic:{}", expectation["subjectId"].as_str()?);
    let nodes = capture["graph"]["nodes"].as_array()?;
    if !nodes
        .iter()
        .any(|node| node["id"] == goal_id && node["appliesAtLevel"] == expectation["level"])
    {
        return None;
    }
    let (analysis, _, _) =
        super::super::control_profile::clean_observation_bundle(&capture, bundle)?;
    (super::super::verify::reconciliation::capture(root).as_ref() == Some(&capture))
        .then_some(analysis)
}
