use semctx_canonical::canonical_json;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq, Eq)]
pub enum HandoffHashError {
    InvalidJson,
    InvalidRecord,
    NoncanonicalBytes,
    ProgressMismatch,
    CapsuleMismatch,
}

pub fn verify_handoff_v2_hashes(
    bytes: &[u8],
    requested_hash: &str,
) -> Result<(), HandoffHashError> {
    let record: Value = serde_json::from_slice(bytes).map_err(|_| HandoffHashError::InvalidJson)?;
    if record["schemaVersion"] != 2 || record["kind"] != "control_handoff_record" {
        return Err(HandoffHashError::InvalidRecord);
    }
    let canonical = canonical_json(&record).map_err(|_| HandoffHashError::NoncanonicalBytes)?;
    if bytes != canonical.as_bytes() {
        return Err(HandoffHashError::NoncanonicalBytes);
    }
    let capsule = &record["capsule"];
    if capsule["schemaVersion"] != 2 || capsule["executionAuthority"] != "none" {
        return Err(HandoffHashError::InvalidRecord);
    }
    if !matches_hash(
        &capsule["progress"],
        "progressHash",
        b"SEMCTX_CONTROL_HANDOFF_PROGRESS_V2\0",
    ) {
        return Err(HandoffHashError::ProgressMismatch);
    }
    if capsule["capsuleHash"].as_str() != Some(requested_hash)
        || !matches_hash(
            capsule,
            "capsuleHash",
            b"SEMCTX_CONTROL_HANDOFF_CAPSULE_V2\0",
        )
    {
        return Err(HandoffHashError::CapsuleMismatch);
    }
    Ok(())
}

fn matches_hash(value: &Value, member: &str, domain: &[u8]) -> bool {
    let Some(mut payload) = value.as_object().cloned() else {
        return false;
    };
    let Some(Value::String(expected)) = payload.remove(member) else {
        return false;
    };
    let Ok(payload) = canonical_json(&Value::Object(payload)) else {
        return false;
    };
    let mut digest = Sha256::new();
    digest.update(domain);
    digest.update(payload.as_bytes());
    expected == format!("sha256:{:x}", digest.finalize())
}

#[cfg(all(feature = "handoff-explain-preview", feature = "resume-v2-preview"))]
pub fn descriptive_step_ids(change_set: &Value) -> Option<Vec<&str>> {
    let expectations = change_set["semanticExpectations"]
        .as_array()?
        .iter()
        .map(|expectation| {
            Some((
                expectation["expectationId"].as_str()?,
                expectation["required"].as_bool()?,
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    let mut descriptive = Vec::new();
    for step in change_set["refinementSteps"].as_array()? {
        let id = step["stepId"].as_str()?;
        let order = step["order"].as_u64()?;
        let output = step["toExpectationIds"]
            .as_array()?
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?;
        let edits = step["repositoryEditIds"].as_array()?;
        let completion = step.as_object()?.get("completionEvidenceRequirementIds");
        let explicit_empty_completion = match completion {
            Some(values) => values.as_array()?.is_empty(),
            None => false,
        };
        let requires_output = expectations
            .iter()
            .any(|(id, required)| *required && output.contains(id));
        if edits.is_empty() && explicit_empty_completion && !requires_output {
            descriptive.push((order, id));
        }
    }
    descriptive.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.encode_utf16().cmp(right.1.encode_utf16()))
    });
    Some(descriptive.into_iter().map(|(_, id)| id).collect())
}
