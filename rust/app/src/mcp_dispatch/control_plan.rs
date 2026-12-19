use std::collections::BTreeSet;
use std::path::Path;

use semctx_canonical::canonical_json;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) fn valid_arguments(arguments: &Value) -> bool {
    arguments["changeId"]
        .as_str()
        .is_some_and(|id| !id.is_empty())
        && arguments
            .get("target")
            .is_none_or(|value| super::control_architecture::target(value).is_some())
        && arguments
            .get("delta")
            .is_none_or(|value| super::control_architecture::validate_delta(value).is_some())
}

pub(crate) fn validate_target(value: &Value) -> Option<Value> {
    super::control_architecture::target(value)
}

pub(crate) fn validate_delta(value: &Value) -> Option<Value> {
    super::control_architecture::validate_delta(value)
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !valid_arguments(arguments) {
        return None;
    }
    let target = match arguments.get("target") {
        Some(value) => Some(super::control_architecture::target(value)?),
        None => None,
    };
    let delta = match arguments.get("delta") {
        Some(value) => Some(super::control_architecture::validate_delta(value)?),
        None => None,
    };
    if delta.is_some() && target.is_none() {
        return Some(json!({
            "readinessError": "INVALID_TASK_INPUT",
            "message": "delta requires an explicit target architecture",
        }));
    }
    let observed = crate::semantic_slice::verify::planning_observation(root)?;
    project_observed_plan(observed, arguments["changeId"].as_str()?, target, delta)
}

fn project_observed_plan(
    observed: crate::semantic_slice::verify::PlanningObservation,
    change_id: &str,
    target: Option<Value>,
    supplied_delta: Option<Value>,
) -> Option<Value> {
    let id = observed.change_id;
    if change_id != id {
        return Some(json!({"readinessError":"INVALID_TASK_INPUT"}));
    }
    let mut status = observed.status;
    status.as_object_mut()?.shift_remove("explanation");
    if !matches!(status["verdict"].as_str(), Some("FRESH" | "STALE")) {
        return None;
    }
    let seal = &status["freshnessSeal"];
    let mut graph = super::control_graph::project(&observed.rows, None)?;
    let evidence = &observed.evidence;
    let evidence_id = evidence["id"].as_str()?;
    let satisfied = evidence["status"] == "tested";
    let source = &evidence["sourceRefs"][0];
    graph["nodes"].as_array_mut()?.push(json!({
        "id":format!("semantic:{evidence_id}"),"plane":"semantic","sourceId":evidence_id,"sourceKind":"evidence",
        "appliesAtLevel":null,"category":null,"label":evidence["statement"],
        "epistemicStatus":if satisfied {"test_observed"} else {"human_declared"},
        "references":[format!("{}:{}",source["file"].as_str()?,source["line"].as_u64()?)],
    }));
    graph["unsupported"] = json!([{"plane":"semantic","sourceId":id,"sourceKind":"change","reason":"control_support_artifact"}]);
    graph["unmapped"] = json!([{"plane":"semantic","sourceId":evidence_id,"sourceKind":"evidence","reason":"applies_at_level_missing"}]);
    let graph_hash = Sha256::digest(canonical_json(&graph).ok()?.as_bytes());
    let current_id = format!("current:{graph_hash:x}");
    let head = format!("git:{}", seal["indexedHeadCommit"].as_str()?);
    let current = super::control_architecture::snapshot_from_graph(
        &graph,
        &current_id,
        &head,
        seal["indexedAt"].as_str()?,
    )?;
    let context = json!({
        "id":id,"serves":[],"preserves":[],
        "requiredEvidence":[{"id":evidence_id,"status":if satisfied {"satisfied"} else {"unsatisfied"},
            "satisfied":satisfied,"attestationIds":if satisfied {vec![evidence_id]} else {vec![]}}],
        "openUnknowns":[],
    });
    if status["verdict"] == "STALE" {
        return Some(json!({
            "schemaVersion":1,"plan":{
                "id":format!("migration:{id}:{current_id}->freshness-blocked"),
                "changeId":id,"planningCommit":head,"status":"BLOCKED",
                "blockedReason":"control_inputs_stale",
                "blockedDetails":[{"schemaVersion":1,"reason":"control_inputs_stale",
                    "subjectIds":status["reasons"],
                    "message":"Control inputs are STALE; rebuild the index before migration planning."}],
                "planningContext":context,"current":current,"steps":[],"outstandingObligations":[],
            },
            "freshnessSeal":seal,"freshnessStatus":status,
        }));
    }
    let target_id = target
        .as_ref()
        .and_then(|value| value["id"].as_str())
        .unwrap_or("missing")
        .to_owned();
    let plan_id = format!("migration:{id}:{current_id}->{target_id}");

    if !satisfied {
        let mut plan = json!({
            "id": plan_id,
            "changeId": id,
            "planningCommit": head,
            "status": "BLOCKED",
            "blockedReason": "required_evidence_unsatisfied",
            "blockedDetails": [{
                "schemaVersion": 1,
                "reason": "required_evidence_unsatisfied",
                "subjectIds": [evidence_id],
                "message": "All required Plane B evidence must be satisfied or explicitly waived.",
            }],
            "planningContext": context,
            "current": current,
        });
        if let Some(target) = target {
            plan["target"] = target;
        }
        if let Some(delta) = supplied_delta {
            plan["delta"] = delta;
        }
        plan["steps"] = json!([]);
        plan["outstandingObligations"] = json!([]);
        return Some(
            json!({"schemaVersion":1,"plan":plan,"freshnessSeal":seal,"freshnessStatus":status}),
        );
    }

    let Some(target) = target else {
        let plan = json!({
            "id": plan_id,
            "changeId": id,
            "planningCommit": head,
            "status": "BLOCKED",
            "blockedReason": "target_architecture_missing",
            "blockedDetails": [{
                "schemaVersion": 1,
                "reason": "target_architecture_missing",
                "subjectIds": [],
                "message": "A target architecture snapshot is required.",
            }],
            "planningContext": context,
            "current": current,
            "steps": [],
            "outstandingObligations": ["target_reviewed"],
        });
        return Some(
            json!({"schemaVersion":1,"plan":plan,"freshnessSeal":seal,"freshnessStatus":status}),
        );
    };

    let computed_delta = super::control_architecture::compare_snapshots(&current, &target)?;
    if let Some(delta) = &supplied_delta
        && !super::control_architecture::deltas_equal(delta, &computed_delta)?
    {
        let plan = json!({
            "id": plan_id,
            "changeId": id,
            "planningCommit": head,
            "status": "BLOCKED",
            "blockedReason": "architecture_delta_inconsistent",
            "blockedDetails": [{
                "schemaVersion": 1,
                "reason": "architecture_delta_inconsistent",
                "subjectIds": [delta["currentSnapshotId"], delta["targetSnapshotId"]],
                "message": "The supplied delta does not match the current and target snapshots.",
            }],
            "planningContext": context,
            "current": current,
            "target": target,
            "delta": computed_delta,
            "steps": [],
            "outstandingObligations": [],
        });
        return Some(
            json!({"schemaVersion":1,"plan":plan,"freshnessSeal":seal,"freshnessStatus":status}),
        );
    }

    let delta = supplied_delta.unwrap_or(computed_delta);
    let affected = affected_coordinate_ids(&delta, &context)?;
    let changes_l4_invariant = !delta["changedInvariantIds"].as_array()?.is_empty()
        || !context["preserves"].as_array()?.is_empty();
    let (steps, obligations) = steps(&id, &affected, changes_l4_invariant);
    let plan = json!({
        "id": plan_id,
        "changeId": id,
        "planningCommit": head,
        "status": "READY",
        "blockedDetails": [],
        "planningContext": context,
        "current": current,
        "target": target,
        "delta": delta,
        "steps": steps,
        "outstandingObligations": obligations,
    });
    Some(json!({"schemaVersion":1,"plan":plan,"freshnessSeal":seal,"freshnessStatus":status}))
}

#[cfg(any(
    all(unix, feature = "unix-mcp-step-authorization-proof"),
    all(windows, feature = "windows-mcp-step-authorization-proof")
))]
pub(super) fn observe_attested_plan(
    root: &Path,
    plan: &Value,
) -> Option<crate::index_read::ControlAttestationSqlObservation> {
    let target = super::control_architecture::target(&plan["target"])?;
    if target["elements"] != json!([]) || target["relations"] != json!([]) {
        return None;
    }
    let (observed, attestation) =
        crate::semantic_slice::verify::authored_attestation::observe(root)?;
    let commit = format!(
        "git:{}",
        attestation.status["freshnessSeal"]["indexedHeadCommit"].as_str()?
    );
    let canonical =
        project_observed_plan(observed, plan["changeId"].as_str()?, Some(target), None)?;
    if canonical["plan"] != *plan || canonical["plan"]["planningCommit"] != commit {
        return None;
    }
    let proof = super::control_attestation_sql::bound_static_singleton(
        &attestation,
        "baseline_captured",
        &commit,
    )??;
    if proof["subject"] != plan["changeId"] {
        return None;
    }
    Some(attestation)
}

#[cfg(all(test, unix, feature = "unix-mcp-step-authorization-proof"))]
#[test]
fn a_plan_claim_without_an_observed_authored_repository_does_not_compose() {
    let root = tempfile::tempdir().unwrap();
    let plan = json!({
        "changeId":"change.fixture", "target":{
            "id":"target:fixture","commit":"git:fixture","capturedAt":"2026-07-23T12:00:00.000Z",
            "elements":[],"relations":[]
        }
    });
    assert!(observe_attested_plan(root.path(), &plan).is_none());
}

fn affected_coordinate_ids(delta: &Value, context: &Value) -> Option<Vec<String>> {
    let mut ids = Vec::new();
    for key in ["added", "removed", "changed"] {
        for item in delta[key].as_array()? {
            ids.push(item["id"].as_str()?.to_owned());
        }
    }
    for item in delta["changedInvariantIds"].as_array()? {
        ids.push(item.as_str()?.to_owned());
    }
    for key in ["serves", "preserves"] {
        for item in context[key].as_array()? {
            let value = item.as_str()?;
            if value.starts_with("repo:") || value.starts_with("semantic:") {
                ids.push(value.to_owned());
            } else {
                ids.push(format!("semantic:{value}"));
            }
        }
    }
    ids.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    ids.dedup();
    Some(ids)
}

type Profile = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
);

const PROFILES: [Profile; 8] = [
    (
        "capture_baseline",
        "capture",
        "Capture current baseline",
        "OBSERVED",
        "MODELED",
        "R0",
        &["baseline_captured"],
    ),
    (
        "characterize_behavior",
        "characterize",
        "Characterize current behavior",
        "MODELED",
        "TARGET_PROPOSED",
        "R0",
        &["behavior_characterized"],
    ),
    (
        "define_target_proofs",
        "introduce",
        "Define and review target proofs",
        "TARGET_PROPOSED",
        "PROOFS_DEFINED",
        "R1",
        &["target_reviewed"],
    ),
    (
        "introduce_parallel",
        "introduce",
        "Introduce replacement in parallel",
        "PROOFS_DEFINED",
        "PARALLEL_IMPLEMENTATION",
        "R1",
        &["replacement_present"],
    ),
    (
        "shadow_validate",
        "shadow_compare",
        "Compare replacement in shadow mode",
        "PARALLEL_IMPLEMENTATION",
        "SHADOW_VALIDATED",
        "R2",
        &[
            "shadow_equivalent",
            "invariants_preserved",
            "rollback_ready",
        ],
    ),
    (
        "cutover_replacement",
        "cutover",
        "Cut over to replacement",
        "SHADOW_VALIDATED",
        "CUTOVER",
        "R3",
        &["cutover_approved", "invariants_preserved", "rollback_ready"],
    ),
    (
        "observe_cutover",
        "observe",
        "Observe the cutover window",
        "CUTOVER",
        "LEGACY_REMOVABLE",
        "R2",
        &["observation_window_passed", "rollback_ready"],
    ),
    (
        "authorize_deletion",
        "deletion_check",
        "Authorize legacy deletion",
        "LEGACY_REMOVABLE",
        "DELETED",
        "R3",
        &[
            "replacement_present",
            "shadow_equivalent",
            "cutover_approved",
            "observation_window_passed",
            "static_dependencies_zero",
            "runtime_dependencies_zero",
            "invariants_preserved",
            "data_migration_complete",
            "rollback_ready",
            "deletion_approved",
        ],
    ),
];

fn steps(
    change: &str,
    affected: &[String],
    changes_l4_invariant: bool,
) -> (Vec<Value>, BTreeSet<&'static str>) {
    let mut prior = Vec::new();
    let mut obligations = BTreeSet::new();
    let steps = PROFILES.into_iter().enumerate().map(|(index,(profile,kind,title,from,to,risk,proofs))| {
        let identifier = format!("migration:{change}:{:02}:{kind}",index+1);
        let mut step = json!({
            "id":identifier,"profile":profile,"kind":kind,"title":title,"fromState":from,"toState":to,
            "risk":risk,"dependsOn":prior,"affectedCoordinateIds":affected,"proofObligations":proofs,
        });
        if matches!(risk,"R2" | "R3") {
            step["rollback"] = json!({"description":format!("Restore the pre-{profile} routing and data path"),
                "testReference":format!("proof:rollback:{profile}")});
        }
        step["changesL4Invariant"] = json!(changes_l4_invariant);
        prior = vec![identifier];
        obligations.extend(proofs);
        step
    }).collect();
    (steps, obligations)
}
