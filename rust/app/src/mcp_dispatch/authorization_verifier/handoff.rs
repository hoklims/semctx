use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SUBJECT_DOMAIN: &[u8] = b"SEMCTX_CHANGE_AUTHORIZATION_SUBJECT_V1\0";

fn digest(domain: &[u8], payload: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(payload);
    format!("sha256:{:x}", hash.finalize())
}

fn strings(value: &Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(Value::as_str).collect()
}

fn utf16_sort(values: &mut [&str]) {
    values.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
}

fn safe_uint(value: &Value) -> Option<u64> {
    let n = value.as_f64()?;
    (n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&n)).then_some(n as u64)
}

fn sorted_projection(source: &Value) -> Option<Value> {
    let mut values = strings(source)?;
    utf16_sort(&mut values);
    Some(json!(values))
}

pub(crate) fn subject_projection_hash(record: &Value, subject: &Value) -> Option<String> {
    let task = &record["request"]["planningBundle"]["taskEnvelope"];
    let capsule = &record["capsule"];
    let projected = json!({
        "schemaVersion": 1,
        "changeId": task.get("changeId")?,
        "changeContractHash": task.get("changeContractHash")?,
        "parentIntentIds": sorted_projection(task.get("parentIntentIds")?)?,
        "nonGoals": sorted_projection(task.get("nonGoals")?)?,
        "expectedBehaviorDelta": sorted_projection(task.get("expectedBehaviorDelta")?)?,
        "declaredReconciliationScope": task.get("declaredReconciliationScope")?,
        "planningCommit": task.get("planningCommit")?,
        "observedCommit": capsule.get("observedCommit")?,
        "observedWorkingDiffHash": capsule.get("observedWorkingDiffHash")?,
        "touchedCoordinateIds": sorted_projection(capsule.get("touchedCoordinateIds")?)?,
        "reconciliationTerminalStatus": capsule.get("reconciliationTerminalStatus")?,
        "reconciliationReasonCodes": capsule.get("reconciliationReasonCodes")?,
    });
    let mut provided = subject.as_object()?.clone();
    let expected = provided.remove("subjectHash")?;
    if safe_uint(provided.get("schemaVersion")?) != Some(1) {
        return None;
    }
    provided.insert("schemaVersion".into(), json!(1));
    if projected != Value::Object(provided) {
        return None;
    }
    let bytes = serde_json_canonicalizer::to_vec(&projected).ok()?;
    let hash = digest(SUBJECT_DOMAIN, &bytes);
    (expected == hash).then_some(hash)
}
