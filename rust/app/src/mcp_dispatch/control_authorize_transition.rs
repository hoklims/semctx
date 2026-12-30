use super::control_attestation_sql::{self, Assessment, details, envelope, keyset};
use crate::index_read::ControlAttestationSqlObservation;
use crate::mcp_dispatch::schema_shape::SchemaShape;
use semctx_mcp_root::RepositoryRootResolver;
use semctx_mcp_stdio::Cancellation;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::OnceLock;

pub(crate) const TOOL: &str = include_str!("control_authorize_transition_tool.json");
const KIND: &str = "authorize_transition";

pub(super) fn is_rust_v2_repo(root: &Path) -> bool {
    crate::index_repository::load_config_json(root)
        .is_some_and(|config| config["version"] == 2 && config["languages"]["rust"] == "on")
}

pub(super) fn observe_rust_attestation(root: &Path) -> Option<ControlAttestationSqlObservation> {
    if !is_rust_v2_repo(root) {
        return None;
    }
    let status = match crate::index_repository::status::observe(root) {
        Ok(status) => status,
        Err(_) => {
            return Some(ControlAttestationSqlObservation {
                status: json!({
                    "verdict": "UNSEALED",
                    "reasons": ["INDEX_SNAPSHOT_MISSING"],
                    "freshnessSeal": Value::Null,
                    "canRunHighRiskControl": false,
                }),
                attestation_set_hash: None,
                attestation_index: None,
                evidence: Value::Null,
            });
        }
    };
    if status["canRunHighRiskControl"] != true || status["verdict"] != "FRESH" {
        return Some(ControlAttestationSqlObservation {
            status,
            attestation_set_hash: None,
            attestation_index: None,
            evidence: Value::Null,
        });
    }
    let snapshot = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root).ok()?;
    let indexed: Value =
        serde_json::from_str(snapshot.control_index_snapshot.as_deref()?).ok()?;
    let attestation_set_hash = indexed["attestationSetHash"]
        .as_str()
        .filter(|hash| !hash.is_empty())
        .map(str::to_owned);
    let attestation_index = snapshot.attestation_index.clone();
    let rows = semctx_index_snapshot::decode_repository_facts(snapshot).ok()?;
    let graph_hash = semctx_index_publication::repository_facts_hash(&rows).ok()?;
    if graph_hash != status["freshnessSeal"]["repositoryGraphHash"] {
        return Some(ControlAttestationSqlObservation {
            status: json!({
                "verdict": "UNSEALED",
                "reasons": ["INDEX_SNAPSHOT_INVALID"],
                "freshnessSeal": Value::Null,
                "canRunHighRiskControl": false,
            }),
            attestation_set_hash: None,
            attestation_index: None,
            evidence: Value::Null,
        });
    }
    if crate::index_repository::status::observe(root).ok().as_ref() != Some(&status) {
        return None;
    }
    let evidence = rows["evidence"].clone();
    Some(ControlAttestationSqlObservation {
        status,
        attestation_set_hash,
        attestation_index,
        evidence,
    })
}

pub(crate) fn call(
    resolver: &mut RepositoryRootResolver,
    arguments: &Value,
    cancellation: &Cancellation,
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
    let assessment = if is_rust_v2_repo(root) {
        control_attestation_sql::assess_observed(arguments, KIND, "baseline_captured", || {
            observe_rust_attestation(root)
        })?
    } else {
        control_attestation_sql::assess(root, arguments, KIND, "baseline_captured")?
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
