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
    let Some(path) = binding["repositoryPath"].as_str() else {
        return false;
    };
    let _ = path;
    let graph_seal = &envelope["coordinateGraphSeal"];
    let commit = &envelope["planningCommit"];
    let Some(mode) = frame["mode"].as_str() else {
        return false;
    };
    let risk_signals = frame["riskSignals"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .map(|item| item.as_str().map(ToOwned::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or_default();
    let Some((profile, risk, required_altitude, _)) =
        super::super::control_profile::select_profile(mode, &risk_signals, None, None, false)
    else {
        return false;
    };
    let Some(steps) = super::super::control_profile::template_refinement_steps(
        profile,
        std::slice::from_ref(expectation),
        std::slice::from_ref(edit),
    ) else {
        return false;
    };
    envelope["profile"] == profile
        && envelope["risk"] == risk
        && envelope["requiredAltitude"] == required_altitude
        && envelope.get("advisoryTargetRef").is_none()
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
        && binding["scope"]["path"] == binding["repositoryPath"]
        && matches!(
            expectation["kind"].as_str(),
            Some("goal" | "behavior" | "capability" | "contract" | "invariant" | "target_element")
        )
        && expectation["required"] == true
        && matches!(expectation["level"].as_u64(), Some(2..=6))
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
