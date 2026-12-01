use std::ffi::OsStr;
use std::path::Path;

use serde_json::{Value, json};

pub(crate) fn dispatch(operation: &OsStr, root: &Path, request: &OsStr) -> Value {
    if !root.is_absolute() {
        return Value::Null;
    }
    dispatch_read(operation, root, request).unwrap_or(Value::Null)
}

fn dispatch_read(operation: &OsStr, root: &Path, request: &OsStr) -> Option<Value> {
    let request = serde_json::from_str::<Value>(request.to_str()?).ok()?;
    if !request.is_object() {
        return None;
    }
    match operation.to_str()? {
        "semantic_check" => {
            let (report, _) = crate::semantic_check::check_at(root)?;
            serde_json::from_str(&report).ok()
        }
        "control_status" => {
            let status = unavailable_report("status", root)?;
            let explanation = status["explanation"].get(0)?;
            Some(json!({
                "schemaVersion": status["schemaVersion"],
                "kind": status["kind"],
                "basis": status["basis"],
                "verdict": status["verdict"],
                "canRunHighRiskControl": status["canRunHighRiskControl"],
                "reasons": status["reasons"],
                "freshnessSeal": status["freshnessSeal"],
                "explanation": [{
                    "reason": explanation["reason"],
                    "code": explanation["code"],
                    "detail": explanation["detail"],
                    "remedy": explanation["remedy"]
                }]
            }))
        }
        "index_health" => {
            let health = unavailable_report("index-health", root)?;
            semctx_index_health_projection::project_index_health_data(health, request)
                .ok()?
                .as_object_mut()?
                .shift_remove("report")
        }
        _ => None,
    }
}

fn unavailable_report(command: &str, root: &Path) -> Option<Value> {
    let report = crate::readiness::unavailable_report(&[
        command.into(),
        "--json".into(),
        "--root".into(),
        root.as_os_str().into(),
    ])?;
    serde_json::from_str(&report).ok()
}
