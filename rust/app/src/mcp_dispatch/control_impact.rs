use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};

use super::control_explain::{integer, qualified_coordinate, valid_bounds};

const CAUSAL_RELATIONS: [&str; 9] = [
    "imports",
    "depends_on",
    "calls",
    "references",
    "extends",
    "implements",
    "tested_by",
    "covers",
    "verifies",
];

pub(crate) fn valid_arguments(arguments: &Value) -> bool {
    arguments["sourceIds"].as_array().is_some_and(|sources| {
        !sources.is_empty()
            && sources
                .iter()
                .all(|source| source.as_str().is_some_and(qualified_coordinate))
    }) && valid_bounds(arguments)
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !valid_arguments(arguments) {
        return None;
    }
    let mut envelope = super::control_graph::report(root)?;
    envelope["kind"] = json!("impact");
    if envelope["terminalStatus"] == "refused" {
        return Some(envelope);
    }
    let graph = &envelope["payload"];
    let mut sources: Vec<_> = arguments["sourceIds"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    sources.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    sources.dedup();

    let nodes: BTreeSet<_> = graph["nodes"]
        .as_array()?
        .iter()
        .filter_map(|node| node["id"].as_str())
        .collect();
    let known_count = sources
        .iter()
        .filter(|source| nodes.contains(*source))
        .count();
    let max_depth = integer(&arguments["maxDepth"]).unwrap_or(8);
    let mut outgoing = false;
    for edge in graph["structuralEdges"].as_array()? {
        let kind = edge["sourceRelation"]
            .as_str()
            .or_else(|| edge["relation"].as_str())?;
        if CAUSAL_RELATIONS.contains(&kind) && sources.contains(&edge["from"].as_str()?) {
            outgoing = true;
        }
    }
    if max_depth != 0 && outgoing {
        return None;
    }
    let truncated = known_count.min(1_000) < sources.len() || outgoing;
    let (terminal, reasons) = if known_count == 0 {
        ("empty", vec!["COORDINATE_UNKNOWN"])
    } else if truncated {
        ("budget_exhausted", vec!["BUDGET_EXHAUSTED"])
    } else {
        ("success", Vec::new())
    };
    envelope["terminalStatus"] = json!(terminal);
    envelope["reasonCodes"] = json!(reasons);
    envelope["payload"] = json!({
        "schemaVersion":1,"sourceIds":sources,"maxDepth":max_depth,
        "maxResults":integer(&arguments["maxResults"]).unwrap_or(100),"maxExpansions":10_000,
        "maxQueue":1_000,"affected":[],"truncated":truncated,
    });
    Some(envelope)
}
