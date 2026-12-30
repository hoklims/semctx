use super::control_attestation_sql::{self, Assessment, details, envelope, keyset, timestamp};
use crate::mcp_dispatch::response::invalid_arguments;
use crate::mcp_dispatch::schema_shape::SchemaShape;
use semctx_mcp_root::RepositoryRootResolver;
use semctx_mcp_stdio::Cancellation;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;

pub(crate) const TOOL: &str = include_str!("control_authorize_step_tool.json");
const KIND: &str = "authorize_step";
const OBLIGATION: &str = "baseline_captured";

pub(crate) fn call(
    resolver: &mut RepositoryRootResolver,
    arguments: &Value,
    cancellation: &Cancellation,
) -> Value {
    static CONTRACT: OnceLock<Option<(SchemaShape, Vec<String>)>> = OnceLock::new();
    if let Some(plan) = arguments.get("plan")
        && plan["status"] == "READY"
        && plan["steps"]
            .as_array()
            .is_none_or(|steps| steps.len() != 8)
    {
        return invalid_arguments();
    }
    let step = &arguments["step"];
    if step["profile"] == "capture_baseline"
        && (step["kind"] != "capture"
            || step["fromState"] != "OBSERVED"
            || step["toState"] != "MODELED"
            || step["risk"] != "R0"
            || !step["proofObligations"]
                .as_array()
                .is_some_and(|proofs| proofs.iter().any(|proof| proof == OBLIGATION)))
    {
        return invalid_arguments();
    }
    control_attestation_sql::call(
        &CONTRACT,
        TOOL,
        "preview_control_authorize_step",
        resolver,
        arguments,
        cancellation,
    )
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !keyset(
        arguments,
        &[
            "plan",
            "step",
            "executionState",
            "evaluatedAt",
            "attestationRequests",
        ],
    ) {
        return None;
    }
    let plan = &arguments["plan"];
    let actual_step = &arguments["step"];
    let execution = &arguments["executionState"];
    let first = plan["steps"].as_array()?.first()?;
    if plan["status"] != "READY"
        || first["profile"] != "capture_baseline"
        || first["proofObligations"] != json!([OBLIGATION])
        || execution["schemaVersion"] != 1
        || !execution["completedSteps"].as_array()?.is_empty()
    {
        return None;
    }
    let mut same_except_title = actual_step.clone();
    same_except_title
        .as_object_mut()?
        .insert("title".to_owned(), first["title"].clone());
    if &same_except_title != first {
        return None;
    }
    let observed = if super::control_authorize_transition::is_rust_v2_repo(root) {
        super::control_authorize_transition::observe_rust_attestation(root)?
    } else {
        super::control_plan::observe_attested_plan(root, plan)?
    };
    let evaluated = timestamp(arguments["evaluatedAt"].as_str()?)?;
    let recorded = timestamp(execution["recordedAt"].as_str()?)?;
    let query = json!({
        "subject":plan["changeId"], "planningCommit":execution["planningCommit"],
        "evaluatedAt":arguments["evaluatedAt"], "attestationRequests":arguments["attestationRequests"]
    });
    let assessment =
        control_attestation_sql::assess_observed(&query, KIND, OBLIGATION, || Some(observed))?;
    let (freshness, mut reasons, ids, accepted, rejected) = match assessment {
        Assessment::Refused(report) => return Some(report),
        Assessment::Admitted {
            freshness,
            reasons,
            ids,
            accepted,
            rejected,
        } => (freshness, reasons, ids, accepted, rejected),
    };

    let proof_evaluation = json!({"obligation":OBLIGATION,"satisfied":reasons.is_empty(),
        "acceptedAttestationIds":ids,"reasons":reasons});
    if !reasons.is_empty() && !reasons.contains(&"proof_missing") {
        reasons.push("proof_missing");
        reasons.sort_unstable();
    }
    let mut authorization_details = details(&reasons);
    let mut add = |reason, subject: &Value, message| {
        reasons.push(reason);
        authorization_details.push(json!({"reason":reason,"subjectId":subject,"message":message}));
    };
    if actual_step != first {
        add(
            "step_invalid",
            &actual_step["id"],
            "The requested step is not the exact step recorded in the plan.",
        );
    }
    if execution["planId"] != plan["id"] {
        add(
            "execution_plan_mismatch",
            &execution["planId"],
            "Execution state belongs to another plan.",
        );
    }
    if recorded > evaluated {
        add(
            "execution_state_stale",
            &execution["planId"],
            "Execution state is dated after the authorization evaluation.",
        );
    }
    if execution["currentState"] != "OBSERVED" {
        add(
            "execution_state_invalid",
            &execution["currentState"],
            "Execution state does not match the step's fromState.",
        );
        add(
            "execution_state_invalid",
            &execution["currentState"],
            "currentState does not match the attested completion prefix.",
        );
    }
    authorization_details.sort_by(|left, right| {
        let key = |entry: &Value| {
            format!(
                "{}:{}",
                entry["reason"].as_str().unwrap_or_default(),
                entry["subjectId"].as_str().unwrap_or_default()
            )
        };
        key(left).encode_utf16().cmp(key(right).encode_utf16())
    });
    let decision_reasons = reasons
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let payload = json!({
        "schemaVersion":2,"decision":if decision_reasons.is_empty() {"ALLOW"} else {"DENY"},
        "stepId":actual_step["id"],"reasons":decision_reasons,"missingDependencies":[],
        "proofEvaluations":[proof_evaluation],"details":authorization_details,
        "acceptedAttestations":accepted,"advisoryRejectedAttestations":rejected,
    });
    Some(envelope(KIND, freshness, payload, !rejected.is_empty()))
}
