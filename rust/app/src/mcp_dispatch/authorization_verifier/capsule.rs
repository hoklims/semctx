use super::primitives::{hash, list, member, nonempty, nonempty_list, ordered_fields, strict};
use serde_json::Value;

const RECORD: &[&str] = &["schemaVersion", "kind", "request", "capsule"];
const CAPSULE: &[&str] = &[
    "schemaVersion",
    "kind",
    "executionAuthority",
    "enforcementMode",
    "blockingEnabled",
    "sourceContentCollected",
    "planningBundleId",
    "planningBundleHash",
    "envelopeId",
    "envelopeHash",
    "changeSetId",
    "changeSetHash",
    "planningCommit",
    "progress",
    "seals",
    "repositoryIdentity",
    "observedCommit",
    "observedWorkingDiffHash",
    "reconciliationTerminalStatus",
    "reconciliationReasonCodes",
    "touchedCoordinateIds",
    "unmappedObservedHunkIds",
    "proofsObtained",
    "descriptiveRefinementStepIds",
    "nextValidTransition",
    "capsuleHash",
];
const SEALS: &[&str] = &[
    "coordinateGraphSeal",
    "indexSeal",
    "baselineFreshnessSeal",
    "reconciliationReportHash",
    "reconciliationAnalysisHash",
    "observationAnalysisHash",
];
const VIOLATION: &[&str] = &[
    "SCOPE_ESCAPE",
    "INVARIANT_DRIFT",
    "UNDECLARED_LIFTED_IMPACT",
    "MISSING_PLANNED_EDIT",
    "UNPLANNED_COORDINATE",
    "TARGET_NOT_REALIZED",
];
const INSUFFICIENCY: &[&str] = &[
    "BASELINE_NOT_CLEAN",
    "OBSERVATION_ANALYSIS_UNAVAILABLE",
    "REFINEMENT_DISCONNECTED",
    "BUDGET_EXHAUSTED",
    "ROUND_TRIP_UNPROVEN",
    "CONCRETE_EDIT_EXPECTATION_MISSING",
    "OBSERVATION_ANALYSIS_INCOMPLETE",
    "REQUIRED_EVIDENCE_UNSATISFIED",
];

pub fn record_shell(record: &Value) -> bool {
    strict(record, RECORD, &[])
        && record["schemaVersion"].as_f64() == Some(2.0)
        && record["kind"] == "control_handoff_record"
}

fn qualified_coordinate(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|id| id.split_once(':'))
        .is_some_and(|(plane, id)| {
            matches!(plane, "repo" | "semantic")
                && !id.is_empty()
                && !id.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        })
}

fn ordered_reasons(value: &Value) -> bool {
    let Some(reasons) = value.as_array() else {
        return false;
    };
    let ranks = reasons
        .iter()
        .map(|reason| {
            VIOLATION
                .iter()
                .chain(INSUFFICIENCY)
                .position(|code| reason == *code)
        })
        .collect::<Option<Vec<_>>>();
    ranks.is_some_and(|ranks| ranks.windows(2).all(|pair| pair[0] < pair[1]))
}

fn transition(transition: &Value, terminal: &Value, reasons: &Value) -> bool {
    match transition["kind"].as_str() {
        Some("refinement_step") => {
            strict(transition, &["kind", "stepId", "order"], &[])
                && nonempty(&transition["stepId"])
                && transition["order"]
                    .as_f64()
                    .is_some_and(|order| order >= 0.0 && order.fract() == 0.0)
        }
        Some("repair_then_reconcile") => {
            strict(transition, &["kind", "reasonCodes"], &[])
                && member(terminal, &["VIOLATED", "UNPROVEN"])
                && ordered_reasons(&transition["reasonCodes"])
                && transition["reasonCodes"].as_array().is_some_and(|repair| {
                    !repair.is_empty()
                        && reasons.as_array().is_some_and(|reasons| {
                            repair.iter().all(|reason| reasons.contains(reason))
                        })
                })
        }
        Some("obtain_proof_then_reconcile") => {
            strict(transition, &["kind", "requirementIds"], &[])
                && terminal == "UNPROVEN"
                && nonempty_list(&transition["requirementIds"], nonempty)
                && ordered_fields(transition, &["requirementIds"])
        }
        Some("verify_change") => strict(transition, &["kind"], &[]) && terminal == "REALIZED",
        _ => false,
    }
}

pub fn shell_bound_to_bundle(capsule: &Value, bundle: &Value) -> bool {
    let terminal = &capsule["reconciliationTerminalStatus"];
    let reasons = &capsule["reconciliationReasonCodes"];
    let reason_class = match terminal.as_str() {
        Some("REALIZED") => reasons.as_array().is_some_and(Vec::is_empty),
        Some("VIOLATED") => reasons.as_array().is_some_and(|reasons| {
            !reasons.is_empty() && reasons.iter().all(|reason| member(reason, VIOLATION))
        }),
        Some("UNPROVEN") => reasons.as_array().is_some_and(|reasons| {
            !reasons.is_empty() && reasons.iter().all(|reason| member(reason, INSUFFICIENCY))
        }),
        _ => false,
    };
    let seals = &capsule["seals"];
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let identities = [
        ("planningBundleId", &bundle["bundleId"]),
        ("planningBundleHash", &bundle["bundleHash"]),
        ("envelopeId", &envelope["envelopeId"]),
        ("envelopeHash", &envelope["envelopeHash"]),
        ("changeSetId", &change_set["changeSetId"]),
        ("changeSetHash", &change_set["changeSetHash"]),
        ("planningCommit", &bundle["planningCommit"]),
    ];
    strict(capsule, CAPSULE, &[])
        && capsule["schemaVersion"].as_f64() == Some(2.0)
        && capsule["kind"] == "control_handoff_capsule"
        && capsule["executionAuthority"] == "none"
        && capsule["enforcementMode"] == "shadow"
        && capsule["blockingEnabled"] == false
        && capsule["sourceContentCollected"] == false
        && identities
            .iter()
            .all(|(field, expected)| &capsule[field] == *expected)
        && nonempty(&capsule["repositoryIdentity"])
        && nonempty(&capsule["observedCommit"])
        && hash(&capsule["observedWorkingDiffHash"])
        && hash(&capsule["capsuleHash"])
        && strict(seals, SEALS, &[])
        && SEALS[..3].iter().all(|seal| seals[seal] == envelope[seal])
        && SEALS[3..5].iter().all(|seal| hash(&seals[seal]))
        && (seals["observationAnalysisHash"].is_null() || hash(&seals["observationAnalysisHash"]))
        && list(&capsule["touchedCoordinateIds"], qualified_coordinate)
        && list(&capsule["unmappedObservedHunkIds"], hash)
        && list(&capsule["descriptiveRefinementStepIds"], nonempty)
        && ordered_fields(
            capsule,
            &["touchedCoordinateIds", "unmappedObservedHunkIds"],
        )
        && reason_class
        && ordered_reasons(reasons)
        && transition(&capsule["nextValidTransition"], terminal, reasons)
}
