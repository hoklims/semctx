use super::control_attestation_sql::{self, Assessment, details, envelope, keyset};
use super::schema_shape::SchemaShape;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::OnceLock;

pub(super) const TOOL: &str = include_str!("control_authorize_transition_tool.json");
const KIND: &str = "authorize_transition";

pub(super) fn call(
    resolver: &mut super::RepositoryRootResolver,
    arguments: &Value,
    cancellation: &super::Cancellation,
) -> Value {
    static CONTRACT: OnceLock<Option<(SchemaShape, Vec<String>)>> = OnceLock::new();
    control_attestation_sql::call(
        &CONTRACT,
        TOOL,
        "preview_control_authorize_transition",
        resolver,
        arguments,
        cancellation,
    )
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !keyset(
        arguments,
        &[
            "fromState",
            "toState",
            "risk",
            "subject",
            "planningCommit",
            "evaluatedAt",
            "proofObligations",
            "changesL4Invariant",
            "attestationRequests",
        ],
    ) {
        return None;
    }
    if arguments["fromState"] != "OBSERVED"
        || arguments["toState"] != "MODELED"
        || arguments["risk"] != "R0"
        || arguments["proofObligations"] != json!(["baseline_captured"])
        || arguments["changesL4Invariant"] != false
    {
        return None;
    }
    let assessment = control_attestation_sql::assess(root, arguments, KIND, "baseline_captured")?;
    let (freshness, reasons, ids, accepted, rejected) = match assessment {
        Assessment::Refused(report) => return Some(report),
        Assessment::Admitted {
            freshness,
            reasons,
            ids,
            accepted,
            rejected,
        } => (freshness, reasons, ids, accepted, rejected),
    };
    let mut decision_reasons = reasons.clone();
    if !reasons.is_empty() && !decision_reasons.contains(&"proof_missing") {
        decision_reasons.push("proof_missing");
        decision_reasons.sort_unstable();
    }
    let payload = json!({
        "schemaVersion":2,"decision":if reasons.is_empty() {"ALLOW"} else {"DENY"},
        "fromState":arguments["fromState"],"toState":arguments["toState"],"risk":arguments["risk"],
        "reasons":decision_reasons,
        "proofEvaluations":[{"obligation":"baseline_captured","satisfied":reasons.is_empty(),
            "acceptedAttestationIds":ids,"reasons":reasons}],
        "details":details(&decision_reasons),"acceptedAttestations":accepted,"advisoryRejectedAttestations":rejected
    });
    Some(envelope(KIND, freshness, payload, !rejected.is_empty()))
}
