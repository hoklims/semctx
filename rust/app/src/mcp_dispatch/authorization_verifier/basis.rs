use super::{bundle, capsule, continuation, progress, proofs};
use serde_json::Value;
pub fn checked_record(record: &Value) -> Result<bool, String> {
    if !capsule::record_shell(record) {
        return Ok(false);
    }
    let capsule = &record["capsule"];
    let progress = &capsule["progress"];
    let Some(request) = progress::validate_request_shell(&record["request"]) else {
        return Ok(false);
    };
    let Some(bundle) = bundle::validated_canonical(request.planning_bundle)? else {
        return Ok(false);
    };
    let Some(receipt) = progress::validate_receipt(progress) else {
        return Ok(false);
    };
    if !capsule::shell_bound_to_bundle(capsule, bundle)
        || request.progress != receipt
        || continuation::matches_completed_step(bundle, progress) != Some(true)
        || !proofs::covers_receipt(capsule)?
        || continuation::matches_transition(bundle, capsule) != Some(true)
    {
        return Ok(false);
    }
    Ok(true)
}
