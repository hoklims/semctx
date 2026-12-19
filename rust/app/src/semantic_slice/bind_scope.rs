use std::path::Path;

use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq)]
pub(crate) enum BindingOutcome {
    Report(Value),
    UnknownCoordinate,
}

pub(crate) fn report(root: &Path, command: &Value) -> Option<BindingOutcome> {
    report_with_inputs(command, |task_id| {
        clean_inputs(root, task_id, super::capture)
    })
}

pub(super) fn report_with_inputs(
    command: &Value,
    load: impl FnOnce(&str) -> Option<(Value, Value)>,
) -> Option<BindingOutcome> {
    if command["schemaVersion"].as_f64() != Some(1.0) || command.as_object()?.len() != 4 {
        return None;
    }
    let task_id = command["taskFrameId"]
        .as_str()
        .filter(|id| !id.is_empty())?;
    let change_id = command["changeId"].as_str()?;
    let [discovery] = command["explicitDiscoveries"].as_array()?.as_slice() else {
        return None;
    };
    let path = discovery["repositoryPath"].as_str()?;
    let coordinate = discovery["coordinateId"].as_str()?;
    let evidence = discovery["evidenceId"].as_str()?;
    let provenance = discovery["evidenceProvenance"].as_str()?;
    let scope = json!({"kind":"file","path":path});
    if discovery.as_object()?.len() != 5
        || discovery["scope"] != scope
        || !matches!(provenance, "static_analysis" | "test" | "manual_discovery")
        || evidence.is_empty()
        || !path.split('/').all(|segment| {
            !matches!(segment, "" | "." | "..")
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
        || !coordinate.starts_with("repo:")
    {
        return None;
    }
    let (observed, frame) = load(task_id)?;
    let created_at = frame["createdAt"]
        .as_str()
        .filter(|value| crate::index_v2_shared::canonical_recorded_time(value))?;
    let change = &observed["change"];
    let mode = frame["mode"].as_str()?;
    let read_signals = |key: &str| -> Option<Vec<String>> {
        let items = frame[key]
            .as_array()?
            .iter()
            .map(|item| item.as_str().map(ToOwned::to_owned))
            .collect::<Option<Vec<_>>>()?;
        Some(super::super::super::control_profile::sorted_unique(items))
    };
    let capability_signals = read_signals("capabilities")?;
    let risk_signals = read_signals("riskSurfaces")?;
    let non_goals = read_signals("nonGoals")?;
    if change["id"] != change_id {
        return None;
    }
    let (profile, risk, required_altitude, compatibility_notes) =
        super::super::super::control_profile::select_profile(
            mode,
            &risk_signals,
            None,
            None,
            false,
        )?;
    let Some(node) = observed["graph"]["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["id"] == coordinate && node["plane"] == "repo")
    else {
        return Some(BindingOutcome::UnknownCoordinate);
    };
    if !node["references"].as_array()?.iter().any(|reference| {
        reference.as_str().is_some_and(|text| {
            text == path
                || text
                    .rsplit_once(':')
                    .is_some_and(|(file, line)| file == path && line.parse::<u64>().is_ok())
        })
    }) {
        return None;
    }
    let baseline = &observed["baseline"];
    let head = &baseline["planningCommit"];
    let graph_seal = &observed["coordinateGraphSeal"];
    let index_seal = &observed["indexSeal"];
    let snapshot = json!({
        "schemaVersion":1,
        "taskFrameId":task_id,
        "rawTaskDigest":hash(frame["rawTask"].as_str()?.as_bytes()),
        "mode":mode,
        "createdAt":created_at,
        "capabilitySignals":capability_signals,
        "riskSignals":risk_signals,
        "descriptiveNonGoals":non_goals,
    });
    let snapshot_hash = domain_hash("SEMCTX_TASK_FRAME_SNAPSHOT_V1\0", &snapshot)?;
    let binding_id = short_id(
        "binding",
        &json!({
            "provenance":"explicit_discovery","coordinateId":coordinate,"repositoryPath":path,
            "evidenceId": evidence,"evidenceProvenance":provenance,"planningCommit":head,"graphSeal":graph_seal,"scope":scope,
        }),
    )?;
    let envelope_id = short_id(
        "envelope",
        &json!({
            "taskFrameId":task_id,"changeId":change_id,"planningCommit":head,"graphSeal":graph_seal,"indexSeal":index_seal,
        }),
    )?;
    let expected_delta = match change["statement"].as_str() {
        Some(text) if !text.is_empty() => vec![json!(text)],
        _ => Vec::new(),
    };
    let mut envelope = json!({
        "schemaVersion":1,"kind":"task_envelope","executionAuthority":"none",
        "envelopeId":envelope_id,"planningCommit":head,"taskFrameSnapshot":snapshot,"taskFrameHash":snapshot_hash,
        "changeId":change_id,"changeContractHash":hash(format!("SEMCTX_CHANGE_CONTRACT_V1\0{}",canonical_json(change).ok()?).as_bytes()),
        "coordinateGraphSeal":graph_seal,"indexSeal":index_seal,"baselineFreshnessSeal":baseline["freshnessSealHash"],
        "profile":profile,"risk":risk,"requiredAltitude":required_altitude,"candidateAnchors":[],
        "resolvedBindings":[{"schemaVersion":1,"bindingId":binding_id,"coordinateId":coordinate,"repositoryPath":path,
            "provenance":"explicit_discovery","evidenceId":evidence,"planningCommit":head,"graphSeal":graph_seal,"scope":scope}],
        "parentIntentIds":[],"preservedInvariantIds":[],"nonGoals":non_goals,"expectedBehaviorDelta":expected_delta,
        "declaredReconciliationScope":{"kind":"file","bindingId":binding_id,"path":path},
        "proofObligationIds":[],"compatibilityNotes":compatibility_notes,
    });
    let envelope_hash = domain_hash("SEMCTX_TASK_ENVELOPE_V1\0", &envelope)?;
    envelope["envelopeHash"] = json!(envelope_hash);
    Some(BindingOutcome::Report(
        json!({"schemaVersion":1,"kind":"prepared_task_envelope","certifying":false,"envelope":envelope,"baseline":baseline}),
    ))
}

pub(super) fn clean_inputs(
    root: &Path,
    task_id: &str,
    capture: impl Fn(&Path) -> Option<Value>,
) -> Option<(Value, Value)> {
    let database = root.join(".semctx/semctx.db");
    let generation = semctx_index_write::capture_index_generation(&database).ok()?;
    let inputs =
        semctx_index_write::capture_context_pack_inputs(&database, Some(task_id)).ok()??;
    let frame = inputs.task_frame();
    let observed = capture(root)?;
    let raw = generation.raw_repository_rows().ok()?;
    let facts = semctx_index_snapshot::decode_index_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )
    .ok()?;
    if !inputs.matches_generation(&generation)
        || facts != observed["repositoryFacts"]
        || [
            "control_index_snapshot_v1",
            "control_observed_hunks_v1",
            "plane_a_index_snapshot_v1",
            "plane_a_unresolved_reference_index_v1",
        ]
        .iter()
        .any(|key| {
            generation.metadata().get(*key).map(String::as_str)
                != observed["indexMetadata"][*key].as_str()
        })
        || generation
            .metadata()
            .contains_key("control_attestation_index_v1")
    {
        return None;
    }
    let still_matches = || {
        let latest = capture(root)?;
        let check =
            semctx_index_write::capture_context_pack_inputs(&database, Some(task_id)).ok()??;
        (check.task_frame() == frame && check.matches_generation(&generation) && latest == observed)
            .then_some(())
    };
    still_matches()?;
    Some((observed, frame.clone()))
}

fn domain_hash(domain: &str, value: &Value) -> Option<String> {
    digest_canonical(&json!({"domain":domain,"value":value})).ok()
}

fn short_id(kind: &str, value: &Value) -> Option<String> {
    let digest = digest_canonical(value).ok()?;
    Some(format!("{kind}:{}", digest.get(7..31)?))
}

fn hash(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

pub(crate) fn worker_report(root: &Path, command: &Value) -> Option<Value> {
    match report(root, command)? {
        BindingOutcome::Report(report) => Some(report),
        BindingOutcome::UnknownCoordinate => Some(json!({"readinessError":"INTERNAL_ERROR"})),
    }
}
