use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};

use super::control_explain::{integer, query_seal};
use crate::mcp_dispatch::altitude_authority::Altitude;

pub(crate) fn valid_arguments(arguments: &Value) -> bool {
    [("maxNodes", 1_000), ("maxEdges", 2_000)]
        .into_iter()
        .all(|(key, limit)| {
            arguments.get(key).is_none_or(|value| {
                integer(value).is_some_and(|number| (1..=limit).contains(&number))
            })
        })
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !valid_arguments(arguments) {
        return None;
    }
    let status_at = || {
        crate::mcp_read_only::unavailable_control_status(root)
            .or_else(|| crate::index_read::mcp_status(root))
    };
    let status = status_at()?;
    let envelope = super::control_graph::report(root)?;
    if status_at().as_ref() != Some(&status)
        || envelope["freshness"]
            != json!({
                "verdict":status["verdict"],"reasons":status["reasons"],
                "seal":query_seal(&status["freshnessSeal"])?,
            })
    {
        return None;
    }

    let max_nodes = integer(&arguments["maxNodes"]).unwrap_or(250) as usize;
    let max_edges = integer(&arguments["maxEdges"]).unwrap_or(500) as usize;
    let payload = &envelope["payload"];
    if !items(&payload["refinementRelations"]).is_empty() {
        return None;
    }
    let all_nodes = items(&payload["nodes"]);
    let selected = select_nodes(all_nodes, max_nodes);
    let ids: BTreeSet<_> = selected
        .iter()
        .filter_map(|node| node["id"].as_str())
        .collect();
    let all_edges = items(&payload["structuralEdges"]);
    let eligible_edges: Vec<_> = all_edges
        .iter()
        .filter(|edge| {
            ids.contains(edge["from"].as_str().unwrap_or_default())
                && ids.contains(edge["to"].as_str().unwrap_or_default())
        })
        .collect();
    let edges: Vec<_> = eligible_edges.iter().take(max_edges).copied().collect();
    let levels: Vec<_> = items(&payload["coverage"]).iter().map(|level| {
        let coordinates: Vec<_> = items(&level["coordinateIds"]).iter()
            .filter(|id| id.as_str().is_some_and(|id| ids.contains(id))).collect();
        json!({"level":level["level"],"categories":level["categories"],"coordinateIds":coordinates})
    }).collect();
    let unsupported = items(&payload["unsupported"]).len();
    let unmapped = items(&payload["unmapped"]).len();
    let seal = &status["freshnessSeal"];
    let summarized = if seal.is_null() {
        Value::Null
    } else {
        json!({
            "kind":seal["kind"],"sealSchemaVersion":seal["sealSchemaVersion"],"sealHash":seal["sealHash"],
            "headAtCapture":seal["headAtCapture"],"indexedHeadCommit":seal["indexedHeadCommit"],
            "indexedAt":seal["indexedAt"],"toolVersion":seal["toolVersion"],
        })
    };
    let mut snapshot = json!({
        "schemaVersion":1,"kind":"control_explorer","repository":{"name":root.file_name()?.to_str()?},
        "executionAuthority":"none",
        "freshness":{"schemaVersion":status["schemaVersion"],"kind":status["kind"],"basis":status["basis"],
            "verdict":status["verdict"],"canRunHighRiskControl":status["canRunHighRiskControl"],
            "reasons":status["reasons"],"seal":summarized},
        "coverage":{"status":envelope["terminalStatus"],"levels":levels.len(),"unsupported":unsupported,
            "unmapped":unmapped,"reasons":envelope["reasonCodes"]},
        "graph":{"schemaVersion":envelope["schemaVersion"],"kind":envelope["kind"],
            "terminalStatus":envelope["terminalStatus"],"reasonCodes":envelope["reasonCodes"],
            "nodes":selected,"structuralEdges":edges,"refinementRelations":[],"levelCoverage":levels,
            "totals":{"nodes":all_nodes.len(),"edges":all_edges.len(),"unsupported":unsupported,"unmapped":unmapped,
                "staleLinks":items(&payload["staleLinks"]).len(),"danglingReferences":items(&payload["danglingReferences"]).len()},
            "omissions":{"nodesByNodeLimit":all_nodes.len()-selected.len(),
                "structuralEdgesByNodeLimit":all_edges.len()-eligible_edges.len(),
                "structuralEdgesByEdgeLimit":eligible_edges.len()-edges.len(),
                "refinementRelationsByMissingEndpoint":0,"refinementRelationsByNodeLimit":0,"refinementRelationsByEdgeLimit":0}},
        "impact":{"status":"not_requested"},
        "authority":Altitude::parse(&json!(6))?.report(&status)?,
        "bounds":{"maxNodes":max_nodes,"maxEdges":max_edges,"returnedNodes":selected.len(),"returnedEdges":edges.len()},
        "truncated":all_nodes.len()!=selected.len() || all_edges.len()!=edges.len(),
    });
    let root = root.to_str()?;
    redact(
        &mut snapshot,
        &[
            root.to_owned(),
            root.replace('\\', "/"),
            root.replace('/', "\\"),
        ],
    );
    Some(snapshot)
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn select_nodes(nodes: &[Value], max_nodes: usize) -> Vec<&Value> {
    if nodes.len() <= max_nodes {
        return nodes.iter().collect();
    }
    let mut represented = BTreeSet::new();
    let mut first = BTreeSet::new();
    for (index, node) in nodes.iter().enumerate() {
        if represented.insert(node["appliesAtLevel"].as_u64()) {
            first.insert(index);
        }
    }
    first
        .iter()
        .copied()
        .chain((0..nodes.len()).filter(|index| !first.contains(index)))
        .take(max_nodes)
        .map(|index| &nodes[index])
        .collect()
}

fn redact(value: &mut Value, paths: &[String]) {
    match value {
        Value::String(text) => {
            for path in paths {
                *text = text.replace(path, "<repository>");
            }
        }
        Value::Array(values) => values.iter_mut().for_each(|value| redact(value, paths)),
        Value::Object(object) => object.values_mut().for_each(|value| redact(value, paths)),
        _ => (),
    }
}
