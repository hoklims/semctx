use std::path::Path;

use semctx_index_snapshot::{ReadinessError, check_checkpointed_index_ready};
use serde_json::{Value, json};

use super::control_explain::{query_seal, stable_sql_facts};

pub(crate) fn valid_arguments(arguments: &Value) -> bool {
    super::control_explain::valid_arguments(arguments)
        && arguments
            .get("direction")
            .is_none_or(|value| matches!(value.as_str(), Some("lift" | "lower")))
        && arguments
            .get("targetLevel")
            .is_none_or(|value| level(value).is_some())
}

fn level(value: &Value) -> Option<u64> {
    let value = value.as_f64()?;
    (value.fract() == 0.0 && (0.0..=6.0).contains(&value)).then_some(value as u64)
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !valid_arguments(arguments) {
        return None;
    }
    if let Err(error) = check_checkpointed_index_ready(root) {
        let code = match error {
            ReadinessError::ConfigNotFound => "CONFIG_NOT_FOUND",
            ReadinessError::RepoNotIndexed => "REPO_NOT_INDEXED",
            ReadinessError::ConfigInvalid => "CONFIG_INVALID",
            _ => return None,
        };
        return Some(json!({"readinessError":code}));
    }
    let source = arguments["sourceId"].as_str()?;
    let direction = arguments["direction"].as_str().unwrap_or("lift");
    let target =
        level(&arguments["targetLevel"]).unwrap_or(if direction == "lift" { 6 } else { 0 });
    let seal = match crate::index_read::mcp_status(root) {
        Some(status) if status["canRunHighRiskControl"] != true => {
            return Some(json!({"readinessError":"CONTROL_INPUTS_UNSAFE"}));
        }
        Some(status) => {
            let rows = stable_sql_facts(root, &status)?;
            let source_node = source.strip_prefix("repo:").is_some_and(|id| {
                rows["graph"]["nodes"]
                    .as_array()
                    .is_some_and(|nodes| nodes.iter().any(|node| node["id"] == id))
            });
            let (visited, reason) = if source_node {
                (vec![source], "MAPPING_MISSING")
            } else {
                (Vec::new(), "COORDINATE_UNKNOWN")
            };
            let mut report = report_base(source, direction, target, visited, json!([]), "empty");
            report["reasonCode"] = json!(reason);
            return finish(report, query_seal(&status["freshnessSeal"])?, 0);
        }
        None => match crate::semantic_slice::trace::sealed_same_level(root, source, target) {
            Some(seal) => seal,
            None => {
                return report_bound_refinement(root, arguments, direction, target).or_else(|| {
                    let graph = super::control_graph::general_control_graph(root)?;
                    unrefined_trace(&graph, source, direction, target)
                });
            }
        },
    };
    let report = report_base(
        source,
        direction,
        target,
        vec![source],
        json!([{"coordinates":[source],"steps":[]}]),
        "success",
    );
    finish(report, query_seal(&seal)?, 0)
}

// The general graph already binds the observed status, facts, model and
// attestation set. Structural links never become certifying refinement steps.
fn unrefined_trace(graph: &Value, source: &str, direction: &str, target: u64) -> Option<Value> {
    let freshness = &graph["freshness"];
    if graph["terminalStatus"] == "refused" && graph["reasonCodes"] == json!(["INDEX_STALE"]) {
        return Some(json!({
            "readinessError":"CONTROL_INPUTS_UNSAFE",
            "readinessDetails":{"verdict":freshness["verdict"],"reasons":freshness["reasons"]},
        }));
    }
    let payload = &graph["payload"];
    if graph["terminalStatus"] != "success"
        || !matches!(freshness["verdict"].as_str(), Some("FRESH" | "DIRTY_KNOWN"))
        || !payload["refinementRelations"].as_array()?.is_empty()
    {
        return None;
    }
    let mut matching = payload["nodes"]
        .as_array()?
        .iter()
        .filter(|node| node["id"] == source);
    let node = matching.next();
    if matching.next().is_some() {
        return None;
    }
    let mut consumed = 0;
    let reason = match node {
        None => Some("COORDINATE_UNKNOWN"),
        Some(item) if item["appliesAtLevel"].is_null() => Some("MAPPING_MISSING"),
        Some(item) => {
            let current = level(&item["appliesAtLevel"])?;
            // A valid search to a different level visits only the source.
            if (direction == "lift" && target > current)
                || (direction == "lower" && target < current)
            {
                consumed = 1;
            }
            (current != target).then_some("REFINEMENT_DISCONNECTED")
        }
    };
    let visited = if node.is_some() {
        vec![source]
    } else {
        Vec::new()
    };
    let report = if let Some(reason) = reason {
        let mut empty = report_base(source, direction, target, visited, json!([]), "empty");
        empty["reasonCode"] = json!(reason);
        empty
    } else {
        report_base(
            source,
            direction,
            target,
            visited,
            json!([{"coordinates":[source],"steps":[]}]),
            "success",
        )
    };
    finish(report, freshness["seal"].clone(), consumed)
}

fn report_bound_refinement(
    root: &Path,
    arguments: &Value,
    direction: &str,
    target: u64,
) -> Option<Value> {
    let mut request = arguments.clone();
    request["direction"] = json!(direction);
    request["targetLevel"] = json!(target);
    let traversal = super::control_traversal::report(root, &request)?;
    match traversal["freshness"]["verdict"].as_str()? {
        "STALE" => {
            return Some(json!({
                "readinessError": "CONTROL_INPUTS_UNSAFE",
                "readinessDetails": {
                    "verdict": traversal["freshness"]["verdict"],
                    "reasons": traversal["freshness"]["reasons"],
                }
            }));
        }
        "FRESH" => {}
        _ => return None,
    }
    let payload = traversal["payload"].as_object()?;
    let mut report = json!({
        "schemaVersion": payload["schemaVersion"],
        "direction": payload["direction"],
        "sourceId": payload["sourceId"],
        "targetLevel": payload["targetLevel"],
        "compatibilityNormalization": payload["compatibilityNormalization"],
    });
    let fields = report.as_object_mut()?;
    for (field, value) in payload {
        if !fields.contains_key(field) {
            fields.insert(field.clone(), value.clone());
        }
    }
    report["freshnessSeal"] = trace_seal(traversal["freshness"]["seal"].clone())?;
    Some(report)
}

fn report_base(
    source: &str,
    direction: &str,
    target: u64,
    visited: Vec<&str>,
    paths: Value,
    status: &str,
) -> Value {
    json!({
        "schemaVersion":2, "direction":direction, "sourceId":source, "targetLevel":target,
        "compatibilityNormalization":[],
        "visitedCoordinateIds":visited, "paths":paths, "governingConstraints":[],
        "proofs":[], "advisoryRelations":[], "terminalStatus":status,
    })
}

fn finish(mut report: Value, seal: Value, consumed: u64) -> Option<Value> {
    report["budget"] =
        json!({"limit":10_000,"consumed":consumed,"remaining":10_000-consumed,"truncated":false});
    report["freshnessSeal"] = trace_seal(seal)?;
    Some(report)
}

fn trace_seal(mut seal: Value) -> Option<Value> {
    let fields = seal.as_object_mut()?;
    for field in ["sealSchemaVersion", "attestationSetHash", "sealHash"] {
        let value = fields.shift_remove(field)?;
        fields.insert(field.to_owned(), value);
    }
    Some(seal)
}
