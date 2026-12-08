use semctx_canonical::canonical_json;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

const SERIALIZED_BUDGET_BYTES: usize = 64 * 1024;
const TRUNCATABLE_SECTIONS: &[&str] = &[
    "objective",
    "declaredDecisions",
    "declaredNonGoals",
    "expectedChanges",
    "observedChanges",
];
const ALL_SECTIONS: &[&str] = &[
    "objective",
    "declaredDecisions",
    "declaredNonGoals",
    "expectedChanges",
    "observedChanges",
    "risks",
    "missingEvidence",
    "nextChecks",
];
const VIOLATION_CODES: &[&str] = &[
    "SCOPE_ESCAPE",
    "INVARIANT_DRIFT",
    "UNDECLARED_LIFTED_IMPACT",
    "MISSING_PLANNED_EDIT",
    "UNPLANNED_COORDINATE",
    "TARGET_NOT_REALIZED",
];
const INSUFFICIENCY_CODES: &[&str] = &[
    "BASELINE_NOT_CLEAN",
    "OBSERVATION_ANALYSIS_UNAVAILABLE",
    "REFINEMENT_DISCONNECTED",
    "BUDGET_EXHAUSTED",
    "ROUND_TRIP_UNPROVEN",
    "CONCRETE_EDIT_EXPECTATION_MISSING",
    "OBSERVATION_ANALYSIS_INCOMPLETE",
    "REQUIRED_EVIDENCE_UNSATISFIED",
];

pub fn explain_record(
    record: &Value,
    requested_hash: &str,
    current: &Value,
    now: &str,
) -> Option<Option<Value>> {
    let bundle = &record["request"]["planningBundle"];
    let capsule = &record["capsule"];
    let mut sections = build_sections(bundle, capsule, requested_hash)?;
    let dependencies = build_dependencies(capsule, current)?;
    let mut omitted = Map::new();
    for key in ALL_SECTIONS {
        omitted.insert((*key).to_owned(), json!(0));
    }
    let build_report =
        |sections: &Map<String, Value>, omitted: &Map<String, Value>| -> Option<Value> {
            let partial = omitted
                .values()
                .any(|count| count.as_u64().is_some_and(|value| value > 0));
            let mut report = json!({
                "schemaVersion": 1,
                "kind": "control_continuation_report",
                "executionAuthority": "none",
                "enforcementMode": "shadow",
                "blockingEnabled": false,
                "sourceContentCollected": false,
                "gateAdmission": "NOT_EVALUATED",
                "requestedCapsuleHash": requested_hash,
                "historicalSource": {
                    "repositoryIdentity": capsule["repositoryIdentity"],
                    "observedCommit": capsule["observedCommit"],
                    "observedWorkingDiffHash": capsule["observedWorkingDiffHash"],
                    "planningCommit": capsule["planningCommit"],
                    "planningBundleHash": capsule["planningBundleHash"],
                    "envelopeHash": capsule["envelopeHash"],
                    "changeSetHash": capsule["changeSetHash"],
                    "baselineFreshnessSealHash": capsule["seals"]["baselineFreshnessSeal"],
                },
                "currentCapture": current,
                "sections": Value::Object(sections.clone()),
                "dependencies": dependencies,
                "completeness": if partial { "partial" } else { "complete" },
                "omittedSectionCounts": Value::Object(omitted.clone()),
            });
            let encoded = canonical_json(&report).ok()?;
            let mut digest = Sha256::new();
            digest.update(b"SEMCTX_CONTROL_CONTINUATION_REPORT_V1\0");
            digest.update(encoded.as_bytes());
            report["reportHash"] = json!(format!("sha256:{:x}", digest.finalize()));
            report["captureTime"] = json!(now);
            Some(report)
        };

    let mut report = build_report(&sections, &omitted)?;
    while canonical_json(&report).ok()?.len() > SERIALIZED_BUDGET_BYTES {
        let mut order = TRUNCATABLE_SECTIONS.to_vec();
        order.sort_by_key(|key| std::cmp::Reverse(sections[*key].as_array().map_or(0, Vec::len)));
        let largest = *order.first()?;
        let items = sections.get_mut(largest)?.as_array_mut()?;
        if items.is_empty() {
            return Some(None);
        }
        items.pop();
        let next_count = omitted[largest].as_u64().unwrap_or(0) + 1;
        omitted.insert(largest.to_owned(), json!(next_count));
        report = build_report(&sections, &omitted)?;
    }

    Some(Some(json!({
        "schemaVersion": 1,
        "kind": "control_continuation_result",
        "operation": "explain",
        "status": "EXPLAINED",
        "reasonCode": null,
        "report": report,
    })))
}

fn build_dependencies(capsule: &Value, current: &Value) -> Option<Vec<Value>> {
    let identity = current["repositoryIdentity"].as_str()?;
    let git_capture_stable =
        current["headCommit"].is_string() && current["workingDiffHash"].is_string();
    let semantic_readable = git_capture_stable
        && matches!(
            current["indexFreshnessVerdict"].as_str(),
            Some("FRESH" | "DIRTY_KNOWN")
        );
    let unstable_git_reason = if git_capture_stable {
        "DEPENDENCY_UNREADABLE"
    } else {
        "CURRENT_STATE_CHANGED"
    };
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
    let source_commit = if git_capture_stable {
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
            unstable_git_reason,
        )
    };
    let diff = if git_capture_stable {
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
            unstable_git_reason,
        )
    };
    let baseline_seal = &capsule["seals"]["baselineFreshnessSeal"];
    let semantic_inputs = if semantic_readable {
        match current["currentFreshnessSealHash"].as_str() {
            Some(seal_hash) => matched(
                "semantic_index_input_binding",
                "semantic_index_inputs",
                baseline_seal.as_str()?,
                seal_hash,
            ),
            None => unavailable(
                "semantic_index_input_binding",
                "semantic_index_inputs",
                baseline_seal,
                "DEPENDENCY_UNREADABLE",
            ),
        }
    } else {
        let reason = if git_capture_stable {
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

fn build_sections(bundle: &Value, capsule: &Value, artifact: &str) -> Option<Map<String, Value>> {
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let mut expectations = change_set["semanticExpectations"].as_array()?.clone();
    expectations.sort_by(|left, right| {
        left["expectationId"]
            .as_str()
            .unwrap_or("")
            .encode_utf16()
            .cmp(right["expectationId"].as_str().unwrap_or("").encode_utf16())
    });

    let declared = |text: &str, field: String| statement(text, "declared", artifact, field);
    let observed =
        |text: &str, field: String| statement(text, "historically_observed", artifact, field);

    let mut objective = Vec::new();
    let mut declared_decisions = Vec::new();
    let mut risks = Vec::new();
    for expectation in &expectations {
        let id = expectation["expectationId"].as_str()?;
        let text = expectation["statement"].as_str()?;
        let field = format!("semanticChangeSet.semanticExpectations[{id}].statement");
        match expectation["kind"].as_str()? {
            "goal" => objective.push(declared(text, field)),
            "capability" | "contract" if expectation["required"] == true => {
                declared_decisions.push(declared(text, field));
            }
            "invariant" => risks.push(declared(text, field)),
            _ => {}
        }
    }
    for (index, note) in envelope["compatibilityNotes"]
        .as_array()?
        .iter()
        .enumerate()
    {
        declared_decisions.push(declared(
            note.as_str()?,
            format!("taskEnvelope.compatibilityNotes[{index}]"),
        ));
    }

    let mut declared_non_goals = Vec::new();
    for (index, non_goal) in envelope["nonGoals"].as_array()?.iter().enumerate() {
        declared_non_goals.push(declared(
            non_goal.as_str()?,
            format!("taskEnvelope.nonGoals[{index}]"),
        ));
    }
    if let Some(descriptive) = envelope["taskFrameSnapshot"]["descriptiveNonGoals"].as_array() {
        for (index, non_goal) in descriptive.iter().enumerate() {
            declared_non_goals.push(declared(
                non_goal.as_str()?,
                format!("taskEnvelope.taskFrameSnapshot.descriptiveNonGoals[{index}]"),
            ));
        }
    }

    let mut expected_changes = Vec::new();
    for (index, delta) in envelope["expectedBehaviorDelta"]
        .as_array()?
        .iter()
        .enumerate()
    {
        expected_changes.push(declared(
            delta.as_str()?,
            format!("taskEnvelope.expectedBehaviorDelta[{index}]"),
        ));
    }
    let mut edits = change_set["repositoryEditExpectations"].as_array()?.clone();
    edits.sort_by(|left, right| {
        left["editId"]
            .as_str()
            .unwrap_or("")
            .encode_utf16()
            .cmp(right["editId"].as_str().unwrap_or("").encode_utf16())
    });
    for edit in &edits {
        let id = edit["editId"].as_str()?;
        let kind = edit["kind"].as_str()?;
        let path_summary = match kind {
            "add" => edit["newPath"].as_str()?.to_owned(),
            "modify" => edit["path"].as_str()?.to_owned(),
            "delete" => edit["oldPath"].as_str()?.to_owned(),
            "rename" => format!(
                "{} -> {}",
                edit["oldPath"].as_str()?,
                edit["newPath"].as_str()?
            ),
            _ => return None,
        };
        expected_changes.push(declared(
            &format!("{kind} {path_summary}"),
            format!("semanticChangeSet.repositoryEditExpectations[{id}]"),
        ));
    }

    let mut observed_changes = Vec::new();
    let mut missing_evidence = Vec::new();
    let transition = &capsule["nextValidTransition"];
    if transition["kind"] == "obtain_proof_then_reconcile" {
        for (index, requirement_id) in transition["requirementIds"].as_array()?.iter().enumerate() {
            missing_evidence.push(observed(
                &format!(
                    "unresolved evidence requirement: {}",
                    requirement_id.as_str()?
                ),
                format!("capsule.nextValidTransition.requirementIds[{index}]"),
            ));
        }
    }

    for (index, code_value) in capsule["reconciliationReasonCodes"]
        .as_array()?
        .iter()
        .enumerate()
    {
        let code = code_value.as_str()?;
        observed_changes.push(observed(
            &format!("reconciliation reason: {code}"),
            format!("capsule.reconciliationReasonCodes[{index}]"),
        ));
        if VIOLATION_CODES.contains(&code) {
            risks.push(observed(
                &format!("violation risk: {code}"),
                format!("capsule.reconciliationReasonCodes[{index}]"),
            ));
        }
        if INSUFFICIENCY_CODES.contains(&code) {
            missing_evidence.push(observed(
                &format!("insufficiency: {code}"),
                format!("capsule.reconciliationReasonCodes[{index}]"),
            ));
        }
    }
    for (index, coordinate) in capsule["touchedCoordinateIds"]
        .as_array()?
        .iter()
        .enumerate()
    {
        observed_changes.push(observed(
            &format!("touched coordinate: {}", coordinate.as_str()?),
            format!("capsule.touchedCoordinateIds[{index}]"),
        ));
    }

    let next_check = next_check_statement(transition, artifact)?;
    let mut map = Map::new();
    map.insert("objective".to_owned(), json!(objective));
    map.insert("declaredDecisions".to_owned(), json!(declared_decisions));
    map.insert("declaredNonGoals".to_owned(), json!(declared_non_goals));
    map.insert("expectedChanges".to_owned(), json!(expected_changes));
    map.insert("observedChanges".to_owned(), json!(observed_changes));
    map.insert("risks".to_owned(), json!(risks));
    map.insert("missingEvidence".to_owned(), json!(missing_evidence));
    map.insert("nextChecks".to_owned(), json!([next_check]));
    Some(map)
}

fn next_check_statement(transition: &Value, artifact: &str) -> Option<Value> {
    let observed = |text: &str, field: &str| {
        statement(text, "historically_observed", artifact, field.to_owned())
    };
    Some(match transition["kind"].as_str()? {
        "refinement_step" => {
            let step = transition["stepId"].as_str()?;
            let order = transition["order"].as_u64()?;
            observed(
                &format!("complete refinement step {step} (order {order})"),
                "capsule.nextValidTransition.stepId",
            )
        }
        "repair_then_reconcile" => {
            let codes = transition["reasonCodes"]
                .as_array()?
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?
                .join(", ");
            observed(
                &format!("repair and reconcile: {codes}"),
                "capsule.nextValidTransition.reasonCodes",
            )
        }
        "obtain_proof_then_reconcile" => {
            let reqs = transition["requirementIds"]
                .as_array()?
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?
                .join(", ");
            observed(
                &format!("obtain proof for: {reqs}"),
                "capsule.nextValidTransition.requirementIds",
            )
        }
        "verify_change" => observed("run verify_change", "capsule.nextValidTransition.kind"),
        _ => return None,
    })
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
