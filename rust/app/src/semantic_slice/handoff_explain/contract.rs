use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};

pub fn valid(record: &Value, requested_hash: &str) -> bool {
    let Some(bytes) = canonical_json(record).ok() else {
        return false;
    };
    super::receipt::verify_handoff_v2_hashes(bytes.as_bytes(), requested_hash).is_ok()
        && super::planning_bundle::verify_persisted_planning_bindings(record).is_ok()
        && super::coordinates::verify_single_sql_coordinate_bindings(record).is_some()
        && known_plan(&record["request"]["planningBundle"])
}

#[cfg(any(
    feature = "control-handoff-capture-cli-preview",
    all(windows, feature = "windows-control-handoff-capture-proof")
))]
pub(in crate::semantic_slice) fn valid_capture_plan(bundle: &Value) -> bool {
    known_plan(bundle) && super::planning_bundle::verify_capture_planning_bindings(bundle).is_ok()
}

fn known_plan(bundle: &Value) -> bool {
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let baseline = &bundle["baseline"];
    let frame = &envelope["taskFrameSnapshot"];
    let binding = &envelope["resolvedBindings"][0];
    let expectation = &change_set["semanticExpectations"][0];
    let edit = &change_set["repositoryEditExpectations"][0];
    let Some(expectation_id) = expectation["expectationId"].as_str() else {
        return false;
    };
    let Some(edit_id) = edit["editId"].as_str() else {
        return false;
    };
    let path = &binding["repositoryPath"];
    let graph_seal = &envelope["coordinateGraphSeal"];
    let commit = &envelope["planningCommit"];
    let steps: Vec<_> = ["localize", "bind_repository", "verify"].iter().enumerate()
        .map(|(index,phase)|json!({
            "schemaVersion":1,"stepId":format!("refinement:local_patch:0{}:{phase}",index+1),
            "order":index,"fromExpectationIds":if index == 0 {vec![]} else {vec![expectation_id]},
            "toExpectationIds":[expectation_id],
            "repositoryEditIds":if index == 1 {vec![edit_id]} else {vec![]},
            "completionEvidenceRequirementIds":[],
        })).collect();
    envelope["profile"] == "local_patch"
        && envelope["risk"] == "R1"
        && envelope["requiredAltitude"] == 1
        && envelope.get("advisoryTargetRef").is_none()
        && frame["mode"] == "bugfix"
        && baseline["cleanliness"] == "FRESH"
        && baseline.get("attestationSetHash") == Some(&Value::Null)
        && empty(
            envelope,
            &[
                "candidateAnchors",
                "parentIntentIds",
                "preservedInvariantIds",
                "nonGoals",
                "proofObligationIds",
            ],
        )
        && empty(
            frame,
            &["capabilitySignals", "riskSignals", "descriptiveNonGoals"],
        )
        && empty(
            change_set,
            &[
                "testReferences",
                "proofObligationIds",
                "acceptanceEvidenceIds",
            ],
        )
        && ordered_strings(&envelope["compatibilityNotes"])
        && ordered_strings(&envelope["expectedBehaviorDelta"])
        && binding["planningCommit"] == *commit
        && binding["graphSeal"] == *graph_seal
        && binding["scope"]["path"] == *path
        && expectation["kind"] == "goal"
        && expectation["required"] == true
        && expectation["level"] == 2
        && change_set["semanticExpectations"]
            .as_array()
            .is_some_and(|items| items.len() == 1)
        && expectation["acceptanceEvidenceIds"] == json!([])
        && edit["acceptanceEvidenceIds"] == json!([])
        && edit["expectedLiftedExpectationIds"] == json!([expectation_id])
        && change_set["refinementSteps"] == json!(steps)
        && digest_canonical(&json!({"domain":"SEMCTX_TASK_FRAME_SNAPSHOT_V1\0","value":frame}))
            .is_ok_and(|hash| envelope["taskFrameHash"] == hash)
}

fn ordered_strings(value: &Value) -> bool {
    value.as_array().is_some_and(|items| {
        let strings = items.iter().map(Value::as_str).collect::<Option<Vec<_>>>();
        strings.is_some_and(|strings| {
            strings
                .windows(2)
                .all(|pair| pair[0].encode_utf16().lt(pair[1].encode_utf16()))
        })
    })
}

fn empty(value: &Value, keys: &[&str]) -> bool {
    keys.iter()
        .all(|key| value[*key].as_array().is_some_and(Vec::is_empty))
}
