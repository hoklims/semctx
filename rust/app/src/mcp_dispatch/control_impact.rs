use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use serde_json::{Value, json};

use super::control_explain::{integer, qualified_coordinate, valid_bounds};

const MAX_PATHS_PER_DESTINATION: usize = 3;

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

fn utf16_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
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
    let mut sources: Vec<String> = arguments["sourceIds"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    sources.sort_by(|left, right| utf16_cmp(left, right));
    sources.dedup();
    let source_set: BTreeSet<&str> = sources.iter().map(String::as_str).collect();

    let nodes: BTreeSet<&str> = graph["nodes"]
        .as_array()?
        .iter()
        .filter_map(|node| node["id"].as_str())
        .collect();
    let max_depth = integer(&arguments["maxDepth"]).unwrap_or(8) as usize;
    let max_results = integer(&arguments["maxResults"]).unwrap_or(100) as usize;
    let max_expansions = integer(&arguments["maxExpansions"]).unwrap_or(10_000) as usize;
    let max_queue = integer(&arguments["maxQueue"]).unwrap_or(1_000) as usize;

    let mut outgoing: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for edge in graph["structuralEdges"].as_array()? {
        let kind = edge["sourceRelation"]
            .as_str()
            .or_else(|| edge["relation"].as_str())?;
        if CAUSAL_RELATIONS.contains(&kind)
            && let Some(from) = edge["from"].as_str()
        {
            outgoing.entry(from).or_default().push(edge);
        }
    }
    for edges in outgoing.values_mut() {
        edges.sort_by(|a, b| {
            utf16_cmp(
                a["to"].as_str().unwrap_or_default(),
                b["to"].as_str().unwrap_or_default(),
            )
            .then_with(|| {
                utf16_cmp(
                    a["relation"].as_str().unwrap_or_default(),
                    b["relation"].as_str().unwrap_or_default(),
                )
            })
        });
    }

    let known_sources: Vec<&str> = sources
        .iter()
        .map(String::as_str)
        .filter(|source| nodes.contains(source))
        .collect();
    let known_count = known_sources.len();

    let mut queue: VecDeque<(Vec<String>, Vec<Value>)> = known_sources
        .into_iter()
        .take(max_queue)
        .map(|id| (vec![id.to_owned()], Vec::new()))
        .collect();
    let mut best_depth: BTreeMap<String, usize> = queue
        .iter()
        .map(|(path_nodes, _)| (path_nodes[0].clone(), 0))
        .collect();
    let mut affected: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut expansions: usize = 0;
    let mut truncated = queue.len() < sources.len();

    while let Some((path_nodes, path_edges)) = queue.pop_front() {
        if expansions >= max_expansions {
            truncated = true;
            break;
        }
        expansions += 1;
        let tail = path_nodes.last()?.as_str();
        let neighbors = outgoing.get(tail).map(Vec::as_slice).unwrap_or(&[]);
        if path_edges.len() >= max_depth {
            if !neighbors.is_empty() {
                truncated = true;
            }
            continue;
        }
        for edge in neighbors {
            let Some(next) = edge["to"].as_str() else {
                continue;
            };
            if path_nodes.iter().any(|existing| existing == next) {
                continue;
            }
            let mut next_nodes = path_nodes.clone();
            next_nodes.push(next.to_owned());
            let mut next_edges = path_edges.clone();
            next_edges.push((*edge).clone());
            let depth = next_edges.len();
            if !source_set.contains(next) {
                let entry = affected.entry(next.to_owned()).or_default();
                if entry.len() < MAX_PATHS_PER_DESTINATION {
                    entry.push(json!({ "nodes": next_nodes, "edges": next_edges }));
                }
                if affected.len() >= max_results {
                    let next_has_out = outgoing.get(next).is_some_and(|e| !e.is_empty());
                    truncated = !queue.is_empty() || next_has_out;
                    queue.clear();
                    break;
                }
            }
            let known_depth = best_depth.get(next).copied();
            if known_depth.is_none_or(|d| depth <= d) {
                best_depth.insert(next.to_owned(), known_depth.map_or(depth, |d| d.min(depth)));
                if queue.len() >= max_queue {
                    truncated = true;
                } else {
                    queue.push_back((next_nodes, next_edges));
                }
            }
        }
    }

    let mut affected_entries: Vec<(String, Vec<Value>)> = affected.into_iter().collect();
    affected_entries.sort_by(|(left, _), (right, _)| utf16_cmp(left, right));
    let affected_json: Vec<Value> = affected_entries
        .into_iter()
        .map(|(id, paths)| json!({ "id": id, "paths": paths }))
        .collect();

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
        "schemaVersion": 1,
        "sourceIds": sources,
        "maxDepth": max_depth,
        "maxResults": max_results,
        "maxExpansions": max_expansions,
        "maxQueue": max_queue,
        "affected": affected_json,
        "truncated": truncated,
    });
    Some(envelope)
}
