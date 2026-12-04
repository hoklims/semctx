use semctx_canonical::canonical_json;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub fn explain_clean_record(
    record_bytes: &[u8],
    requested_hash: &str,
    current: &Value,
    now: &str,
) -> Option<Value> {
    super::receipt::verify_handoff_v2_hashes(record_bytes, requested_hash).ok()?;
    let record: Value = serde_json::from_slice(record_bytes).ok()?;
    super::planning_bundle::verify_persisted_planning_bindings(&record).ok()?;
    super::coordinates::verify_single_sql_coordinate_bindings(&record)?;
    let bundle = &record["request"]["planningBundle"];
    let capsule = &record["capsule"];
    if !bounded_capsule_shape(&record) {
        return None;
    }
    let identity = current["repositoryIdentity"].as_str()?;
    if !matches!(
        current["indexFreshnessVerdict"].as_str(),
        Some("FRESH" | "STALE" | "UNSEALED")
    ) || capsule["repositoryIdentity"] != identity
        || capsule["executionAuthority"] != "none"
        || capsule["enforcementMode"] != "shadow"
        || capsule["blockingEnabled"] != false
        || capsule["sourceContentCollected"] != false
    {
        return None;
    }
    let sections = sections(bundle, capsule, requested_hash)?;
    let dependencies = dependencies(capsule, current)?;
    let mut report = json!({
        "schemaVersion":1,"kind":"control_continuation_report","executionAuthority":"none",
        "enforcementMode":"shadow","blockingEnabled":false,"sourceContentCollected":false,
        "gateAdmission":"NOT_EVALUATED","requestedCapsuleHash":requested_hash,
        "historicalSource":{
            "repositoryIdentity":capsule["repositoryIdentity"],"observedCommit":capsule["observedCommit"],
            "observedWorkingDiffHash":capsule["observedWorkingDiffHash"],"planningCommit":capsule["planningCommit"],
            "planningBundleHash":capsule["planningBundleHash"],"envelopeHash":capsule["envelopeHash"],
            "changeSetHash":capsule["changeSetHash"],"baselineFreshnessSealHash":capsule["seals"]["baselineFreshnessSeal"],
        },
        "currentCapture":current,"sections":sections,"dependencies":dependencies,
        "completeness":"complete",
        "omittedSectionCounts":{"objective":0,"declaredDecisions":0,"declaredNonGoals":0,"expectedChanges":0,
            "observedChanges":0,"risks":0,"missingEvidence":0,"nextChecks":0},
    });
    let encoded = canonical_json(&report).ok()?;
    let mut digest = Sha256::new();
    digest.update(b"SEMCTX_CONTROL_CONTINUATION_REPORT_V1\0");
    digest.update(encoded.as_bytes());
    report["reportHash"] = json!(format!("sha256:{:x}", digest.finalize()));
    report["captureTime"] = json!(now);
    if canonical_json(&report).ok()?.len() > 64 * 1024 {
        return None;
    }
    Some(json!({
        "schemaVersion":1,"kind":"control_continuation_result","operation":"explain",
        "status":"EXPLAINED","reasonCode":null,"report":report,
    }))
}

fn bounded_capsule_shape(record: &Value) -> bool {
    let request = &record["request"];
    let capsule = &record["capsule"];
    let progress = &capsule["progress"];
    let seals = &capsule["seals"];
    let transition = &capsule["nextValidTransition"];
    count(record, 4)
        && count(request, 3)
        && request["schemaVersion"] == 2
        && count(capsule, 26)
        && capsule["kind"] == "control_handoff_capsule"
        && count(progress, 8)
        && [
            "certifiedExpectationIds",
            "matchedRepositoryEditIds",
            "satisfiedEvidenceRequirementIds",
        ]
        .iter()
        .all(|key| progress[*key] == json!([]))
        && count(seals, 6)
        && [
            "baselineFreshnessSeal",
            "coordinateGraphSeal",
            "indexSeal",
            "observationAnalysisHash",
            "reconciliationAnalysisHash",
            "reconciliationReportHash",
        ]
        .iter()
        .all(|key| sha256(&seals[*key]))
        && nonempty(&capsule["observedCommit"]).is_some()
        && sha256(&capsule["observedWorkingDiffHash"])
        && capsule["proofsObtained"] == json!([])
        && capsule["unmappedObservedHunkIds"] == json!([])
        && count(transition, 3)
}

fn count(value: &Value, size: usize) -> bool {
    value.as_object().is_some_and(|fields| fields.len() == size)
}

fn sha256(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .is_some_and(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
}

pub fn dependencies(capsule: &Value, current: &Value) -> Option<Vec<Value>> {
    let identity = current["repositoryIdentity"].as_str()?;
    let stable = current["indexFreshnessVerdict"] != "UNSEALED";
    let unavailable = |obligation, kind, baseline: &Value, reason| {
        let mut failure = unknown(
            obligation,
            kind,
            "repository",
            "historically_observed",
            reason,
        );
        failure["baselineRef"] = baseline.clone();
        failure
    };
    let source_commit = if stable {
        matched(
            "source_commit_binding",
            "source_commit",
            capsule["observedCommit"].as_str()?,
            current["headCommit"].as_str()?,
        )
    } else {
        unavailable(
            "source_commit_binding",
            "source_commit",
            &capsule["observedCommit"],
            "CURRENT_STATE_CHANGED",
        )
    };
    let diff = if stable {
        matched(
            "working_diff_binding",
            "diff",
            capsule["observedWorkingDiffHash"].as_str()?,
            current["workingDiffHash"].as_str()?,
        )
    } else {
        unavailable(
            "working_diff_binding",
            "diff",
            &capsule["observedWorkingDiffHash"],
            "CURRENT_STATE_CHANGED",
        )
    };
    let baseline_seal = &capsule["seals"]["baselineFreshnessSeal"];
    let semantic_inputs = if current["indexFreshnessVerdict"] == "FRESH" {
        matched(
            "semantic_index_input_binding",
            "semantic_index_inputs",
            baseline_seal.as_str()?,
            current["currentFreshnessSealHash"].as_str()?,
        )
    } else {
        let reason = if stable {
            "DEPENDENCY_UNVERIFIED"
        } else {
            "CURRENT_STATE_CHANGED"
        };
        unavailable(
            "semantic_index_input_binding",
            "semantic_index_inputs",
            baseline_seal,
            reason,
        )
    };
    let mut values = vec![
        matched(
            "repository_identity_binding",
            "repository_identity",
            capsule["repositoryIdentity"].as_str()?,
            identity,
        ),
        unknown(
            "worktree_identity_binding",
            "worktree_identity",
            "repository",
            "historically_observed",
            "DEPENDENCY_UNVERIFIED",
        ),
        source_commit,
        diff,
        semantic_inputs,
    ];
    values.extend(
        [
            "producer_tool",
            "configuration",
            "environment",
            "policy",
            "expiry",
        ]
        .into_iter()
        .map(|kind| {
            unknown(
                &format!("evidence_{kind}_binding"),
                kind,
                "evidence",
                "declared",
                "DEPENDENCY_MISSING",
            )
        }),
    );
    Some(values)
}

fn sections(bundle: &Value, capsule: &Value, artifact: &str) -> Option<Value> {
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
    let transition = &capsule["nextValidTransition"];
    if !count(expectation, 8)
        || expectation["schemaVersion"] != 1
        || !nonempty(&expectation["subjectId"]).is_some_and(|subject| {
            capsule["progress"]["currentCoordinateId"]
                .as_str()
                .and_then(|coordinate| coordinate.strip_prefix("semantic:"))
                == Some(subject)
        })
        || expectation["acceptanceEvidenceIds"] != json!([])
        || expectation["kind"] != "goal"
        || expectation["required"] != true
        || expectation["level"] != 2
        || edit["kind"] != "modify"
        || capsule["reconciliationReasonCodes"] != json!(["MISSING_PLANNED_EDIT"])
        || capsule["reconciliationTerminalStatus"] != "VIOLATED"
        || transition["kind"] != "refinement_step"
        || capsule["descriptiveRefinementStepIds"]
            != json!(super::receipt::descriptive_step_ids(change_set)?)
        || ["nonGoals", "proofObligationIds"]
            .iter()
            .any(|key| envelope[*key] != json!([]))
        || envelope["taskFrameSnapshot"]["descriptiveNonGoals"] != json!([])
    {
        return None;
    }
    let declared = |text, field: String| statement(text, "declared", artifact, field);
    let observed = |text, field: String| statement(text, "historically_observed", artifact, field);
    let expectation_id = nonempty(&expectation["expectationId"])?;
    let edit_id = nonempty(&edit["editId"])?;
    let order = transition["order"].as_u64()?;
    let step = nonempty(&transition["stepId"])?;
    let first = change_set["refinementSteps"].as_array()?.first()?;
    if first["order"].as_u64() != Some(order) || first["stepId"] != step {
        return None;
    }
    let mut changes = strings(&envelope["expectedBehaviorDelta"], |text, index| {
        declared(text, format!("taskEnvelope.expectedBehaviorDelta[{index}]"))
    })?;
    let edit_summary = format!("modify {}", nonempty(&edit["path"])?);
    changes.push(declared(
        &edit_summary,
        format!("semanticChangeSet.repositoryEditExpectations[{edit_id}]"),
    ));
    let next = format!("complete refinement step {step} (order {order})");
    Some(json!({
        "objective":[declared(nonempty(&expectation["statement"])?,format!("semanticChangeSet.semanticExpectations[{expectation_id}].statement"))],
        "declaredDecisions":strings(&envelope["compatibilityNotes"], |text,index| declared(text,format!("taskEnvelope.compatibilityNotes[{index}]")))?,
        "declaredNonGoals":[],"expectedChanges":changes,
        "observedChanges":[observed("reconciliation reason: MISSING_PLANNED_EDIT","capsule.reconciliationReasonCodes[0]".to_owned())],
        "risks":[observed("violation risk: MISSING_PLANNED_EDIT","capsule.reconciliationReasonCodes[0]".to_owned())],
        "missingEvidence":[],"nextChecks":[observed(&next,"capsule.nextValidTransition.stepId".to_owned())],
    }))
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn strings<'a>(
    value: &'a Value,
    statement: impl Fn(&'a str, usize) -> Value,
) -> Option<Vec<Value>> {
    value
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, item)| Some(statement(nonempty(item)?, index)))
        .collect()
}

fn statement(text: &str, provenance: &str, hash: &str, field: String) -> Value {
    json!({"text":text,"provenance":provenance,"sourceArtifactHash":hash,"sourceField":field})
}

fn matched(obligation: &str, kind: &str, baseline: &str, current: &str) -> Value {
    let (status, reason) = if baseline == current {
        ("APPLICABLE", "MATCH")
    } else {
        ("STALE", "CHANGED")
    };
    json!({"obligation":obligation,"scope":"repository","dependencyKind":kind,"baselineRef":baseline,
        "currentRef":current,"provenance":"historically_observed","status":status,"closedReason":reason})
}

fn unknown(obligation: &str, kind: &str, scope: &str, provenance: &str, reason: &str) -> Value {
    json!({"obligation":obligation,"scope":scope,"dependencyKind":kind,"baselineRef":null,
        "currentRef":null,"provenance":provenance,"status":"UNKNOWN","closedReason":reason})
}
