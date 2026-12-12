use std::path::Path;

use semctx_canonical::canonical_json;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) fn valid_arguments(arguments: &Value) -> bool {
    arguments["sourceId"]
        .as_str()
        .is_some_and(qualified_coordinate)
        && valid_bounds(arguments)
}

pub(super) fn qualified_coordinate(id: &str) -> bool {
    id.strip_prefix("repo:")
        .or_else(|| id.strip_prefix("semantic:"))
        .is_some_and(|id| !id.is_empty() && !id.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
}

pub(super) fn valid_bounds(arguments: &Value) -> bool {
    [("maxDepth", 0, 100), ("maxResults", 1, 10_000)]
        .into_iter()
        .all(|(key, minimum, maximum)| {
            arguments.get(key).is_none_or(|value| {
                integer(value).is_some_and(|number| (minimum..=maximum).contains(&number))
            })
        })
}

pub(super) fn integer(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && (0.0..=10_000.0).contains(&number)).then_some(number as u64)
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !valid_arguments(arguments) {
        return None;
    }
    let Some(status) = crate::mcp_read_only::unavailable_control_status(root)
        .or_else(|| crate::index_read::mcp_status(root))
    else {
        let (freshness, graph) = super::control_graph::authored(root)?;
        return authored_report(freshness, &graph, arguments);
    };
    let seal = query_seal(&status["freshnessSeal"])?;
    let freshness = json!({
        "verdict":status["verdict"],
        "reasons":status["reasons"],
        "seal":seal,
    });
    let (terminal, reason, payload) = if status["canRunHighRiskControl"] != true {
        ("refused", "INDEX_STALE", Value::Null)
    } else {
        let source = arguments["sourceId"].as_str()?;
        let rows = stable_sql_facts(root, &status)?;
        if rows["graph"]["edges"].as_array()?.iter().any(|edge| {
            matches!(
                edge["kind"].as_str(),
                Some("serves" | "justifies" | "preserves")
            )
        }) {
            return None;
        }
        let present = source.strip_prefix("repo:").is_some_and(|id| {
            rows["graph"]["nodes"]
                .as_array()
                .is_some_and(|nodes| nodes.iter().any(|node| node["id"] == id))
        });
        let (reason, unknown) = if present {
            ("REFINEMENT_DISCONNECTED", "rationale_not_authored")
        } else {
            ("COORDINATE_UNKNOWN", "coordinate_missing")
        };
        (
            "empty",
            reason,
            json!({
                "schemaVersion":1, "sourceId":source,
                "maxDepth":integer(&arguments["maxDepth"]).unwrap_or(8),
                "maxResults":integer(&arguments["maxResults"]).unwrap_or(100),
                "maxExpansions":10_000, "maxQueue":1_000,
                "known":false, "rationaleIds":[], "paths":[], "unknownReason":unknown,
            }),
        )
    };
    Some(json!({
        "schemaVersion":1, "kind":"explanation", "freshness":freshness,
        "terminalStatus":terminal, "reasonCodes":[reason], "payload":payload,
    }))
}

fn authored_report(freshness: Value, graph: &Value, arguments: &Value) -> Option<Value> {
    if graph.is_null() && freshness["verdict"] == "STALE" {
        return Some(json!({
            "schemaVersion":1, "kind":"explanation", "freshness":freshness,
            "terminalStatus":"refused", "reasonCodes":["INDEX_STALE"], "payload":null
        }));
    }
    if freshness["verdict"] != "FRESH" {
        return None;
    }
    let source = arguments["sourceId"].as_str()?;
    let node = graph["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["id"] == source);
    let known = match node {
        Some(node)
            if node["plane"] == "semantic"
                && matches!(node["category"].as_str(), Some("goal" | "strategy")) =>
        {
            true
        }
        Some(_) => return None,
        None => false,
    };
    let mut payload = json!({
        "schemaVersion":1, "sourceId":source,
        "maxDepth":integer(&arguments["maxDepth"]).unwrap_or(8),
        "maxResults":integer(&arguments["maxResults"]).unwrap_or(100),
        "maxExpansions":10_000, "maxQueue":1_000,
        "known":known, "rationaleIds":[], "paths":[],
    });
    if known {
        payload["rationaleIds"] = json!([source]);
        payload["paths"] = json!([{"nodes":[source], "edges":[]}]);
    } else {
        payload["unknownReason"] = json!("coordinate_missing");
    }
    Some(json!({
        "schemaVersion":1, "kind":"explanation", "freshness":freshness,
        "terminalStatus":if known { "success" } else { "empty" },
        "reasonCodes":if known { vec![] } else { vec!["COORDINATE_UNKNOWN"] }, "payload":payload
    }))
}

pub(super) fn stable_sql_facts(root: &Path, status: &Value) -> Option<Value> {
    let versioned_seal = &status["freshnessSeal"];
    let rows = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root)
        .ok()
        .and_then(|snapshot| semctx_index_snapshot::decode_sql_facts(snapshot).ok())?;
    if semctx_index_publication::repository_facts_hash(&rows).ok()?
        != versioned_seal["repositoryGraphHash"]
        || semctx_index_publication::observe_empty_model(root).ok()?
            != versioned_seal["semanticModelHash"]
        || crate::index_read::mcp_status(root).as_ref() != Some(status)
    {
        return None;
    }
    Some(rows)
}

pub(super) fn query_seal(status_seal: &Value) -> Option<Value> {
    query_seal_with_attestations(status_seal, None)
}

pub(super) fn query_seal_with_attestations(
    status_seal: &Value,
    attestation_set_hash: Option<&str>,
) -> Option<Value> {
    if status_seal.is_null() {
        return Some(Value::Null);
    }
    if status_seal["sealSchemaVersion"] != 1 {
        return None;
    }
    let mut seal = status_seal.clone();
    seal.as_object_mut()?.shift_remove("sealHash");
    seal["sealSchemaVersion"] = json!(2);
    seal["attestationSetHash"] = json!(attestation_set_hash);
    let mut hash = Sha256::new();
    hash.update(b"SEMCTX_CONTROL_FRESHNESS_SEAL_V2\0");
    hash.update(canonical_json(&seal).ok()?);
    seal["sealHash"] = json!(format!("sha256:{:x}", hash.finalize()));
    Some(seal)
}
