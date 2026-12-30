use super::control_attestation_sql::{self, Assessment, details, envelope, keyset};
use crate::mcp_dispatch::schema_shape::SchemaShape;
use semctx_mcp_root::RepositoryRootResolver;
use semctx_mcp_stdio::Cancellation;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;

pub(crate) const TOOL: &str = include_str!("control_authorize_deletion_tool.json");
const KIND: &str = "authorize_deletion";
const PROVED_PROFILE: &str = "replacement_present";
const OBLIGATIONS: &[&str] = &[
    PROVED_PROFILE,
    "shadow_equivalent",
    "cutover_approved",
    "observation_window_passed",
    "static_dependencies_zero",
    "runtime_dependencies_zero",
    "invariants_preserved",
    "data_migration_complete",
    "rollback_ready",
    "deletion_approved",
];

pub(crate) fn call(
    resolver: &mut RepositoryRootResolver,
    arguments: &Value,
    cancellation: &Cancellation,
) -> Value {
    static CONTRACT: OnceLock<Option<(SchemaShape, Vec<String>)>> = OnceLock::new();
    control_attestation_sql::call(
        &CONTRACT,
        TOOL,
        "preview_control_authorize_deletion",
        resolver,
        arguments,
        cancellation,
    )
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !keyset(
        arguments,
        &[
            "subject",
            "planningCommit",
            "evaluatedAt",
            "attestationRequests",
        ],
    ) {
        return None;
    }
    let assessment = if super::control_authorize_transition::is_rust_v2_repo(root) {
        control_attestation_sql::assess_observed(arguments, KIND, PROVED_PROFILE, || {
            super::control_authorize_transition::observe_rust_attestation(root)
        })?
    } else {
        control_attestation_sql::assess(root, arguments, KIND, PROVED_PROFILE)?
    };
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

    let proof_evaluations = OBLIGATIONS.iter().map(|obligation| {
        if *obligation == PROVED_PROFILE {
            json!({"obligation":obligation,"satisfied":reasons.is_empty(),"acceptedAttestationIds":ids,"reasons":reasons})
        } else {
            json!({"obligation":obligation,"satisfied":false,"acceptedAttestationIds":[],"reasons":["proof_missing"]})
        }
    }).collect::<Vec<_>>();
    let decision_reasons = ["human_approval_missing", "proof_missing"]
        .into_iter()
        .chain(reasons)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let payload = json!({
        "schemaVersion":2,"decision":"DENY","subject":arguments["subject"],
        "reasons":decision_reasons,"proofEvaluations":proof_evaluations,
        "details":details(&decision_reasons),"acceptedAttestations":accepted,"advisoryRejectedAttestations":rejected,
    });
    Some(envelope(KIND, freshness, payload, !rejected.is_empty()))
}
