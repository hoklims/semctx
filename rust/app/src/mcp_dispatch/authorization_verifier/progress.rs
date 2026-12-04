use semctx_canonical::canonical_json;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const PROGRESS_DOMAIN: &[u8] = b"SEMCTX_CONTROL_HANDOFF_PROGRESS_V2\0";
const WORK_FIELDS: [&str; 3] = [
    "matchedRepositoryEditIds",
    "certifiedExpectationIds",
    "satisfiedEvidenceRequirementIds",
];

#[derive(Debug, PartialEq, Eq)]
pub struct ProgressLocation<'a> {
    pub coordinate_id: &'a str,
    pub completed_step_id: Option<&'a str>,
}

pub struct CaptureRequestShell<'a> {
    pub planning_bundle: &'a Value,
    pub progress: ProgressLocation<'a>,
}

fn exact<'a>(value: &'a Value, fields: &[&str]) -> Option<&'a Map<String, Value>> {
    let object = value.as_object()?;
    (object.len() == fields.len() && fields.iter().all(|field| object.contains_key(*field)))
        .then_some(object)
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn sha256(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn coordinate(value: &Value) -> Option<&str> {
    let value = nonempty(value)?;
    let qualified = value.split_once(':').is_some_and(|(scope, id)| {
        matches!(scope, "repo" | "semantic")
            && !id.is_empty()
            && !id.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
    });
    (qualified || sha256(value)).then_some(value)
}

fn nonnegative_integer(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|number| number.is_finite() && *number >= 0.0 && number.fract() == 0.0)
}

pub fn validate_pointer(value: &Value) -> Option<ProgressLocation<'_>> {
    let completed_step_id = match value["state"].as_str()? {
        "not_started" => {
            exact(value, &["state", "currentCoordinateId"])?;
            None
        }
        "step_completed" => {
            exact(
                value,
                &["state", "currentCoordinateId", "completedRefinementStepId"],
            )?;
            Some(nonempty(&value["completedRefinementStepId"])?)
        }
        _ => return None,
    };
    Some(ProgressLocation {
        coordinate_id: coordinate(&value["currentCoordinateId"])?,
        completed_step_id,
    })
}

pub fn validate_request_shell(value: &Value) -> Option<CaptureRequestShell<'_>> {
    let object = exact(value, &["schemaVersion", "planningBundle", "progress"])?;
    if object["schemaVersion"].as_f64() != Some(2.0) {
        return None;
    }
    Some(CaptureRequestShell {
        planning_bundle: &object["planningBundle"],
        progress: validate_pointer(&object["progress"])?,
    })
}

fn canonical_array(value: &Value) -> Option<bool> {
    let items = value
        .as_array()?
        .iter()
        .map(nonempty)
        .collect::<Option<Vec<_>>>()?;
    items
        .windows(2)
        .all(|pair| pair[0].encode_utf16().lt(pair[1].encode_utf16()))
        .then_some(items.is_empty())
}

pub fn validate_receipt(value: &Value) -> Option<ProgressLocation<'_>> {
    let object = exact(
        value,
        &[
            "state",
            "currentCoordinateId",
            "currentAbstractionLevel",
            "completedRefinementStep",
            "matchedRepositoryEditIds",
            "certifiedExpectationIds",
            "satisfiedEvidenceRequirementIds",
            "progressHash",
        ],
    )?;
    let coordinate_id = coordinate(&object["currentCoordinateId"])?;
    if nonnegative_integer(&object["currentAbstractionLevel"])? > 6.0 {
        return None;
    }
    let empty = WORK_FIELDS
        .iter()
        .map(|field| canonical_array(&object[*field]))
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .all(|empty| empty);
    let step = &object["completedRefinementStep"];
    let completed_step_id = match object["state"].as_str()? {
        "not_started" if step.is_null() && empty => None,
        "step_completed" if !empty => {
            let step = exact(step, &["stepId", "order"])?;
            nonnegative_integer(&step["order"])?;
            Some(nonempty(&step["stepId"])?)
        }
        _ => return None,
    };

    let expected_hash = object["progressHash"]
        .as_str()
        .filter(|hash| sha256(hash))?;
    let mut payload = object.clone();
    payload.remove("progressHash");
    let payload = canonical_json(&Value::Object(payload)).ok()?;
    let mut digest = Sha256::new();
    digest.update(PROGRESS_DOMAIN);
    digest.update(payload.as_bytes());
    if expected_hash != format!("sha256:{:x}", digest.finalize()) {
        return None;
    }
    Some(ProgressLocation {
        coordinate_id,
        completed_step_id,
    })
}
