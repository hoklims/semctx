use super::{edge, project_declarations, source_refs, utf16};
use crate::semantic_check::general::{coordinate_resolver, dangling_references};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn issue(plane: &str, id: &str, kind: &str, reason: &str) -> Value {
    json!({"plane":plane, "sourceId":id, "sourceKind":kind, "reason":reason})
}

fn canonical_issues(mut issues: Vec<Value>) -> Value {
    issues.sort_by(|left, right| {
        ["plane", "sourceId", "sourceKind", "reason"]
            .into_iter()
            .map(|field| {
                utf16(
                    left[field].as_str().unwrap_or_default(),
                    right[field].as_str().unwrap_or_default(),
                )
            })
            .find(|order| !order.is_eq())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    issues.dedup();
    Value::Array(issues)
}

pub(super) fn project(facts: &Value, model: &Value) -> Option<Value> {
    let nodes = model["nodes"].as_array()?;
    let changes = model["changes"].as_array()?;
    let ids = |items: &[Value]| {
        items
            .iter()
            .map(|item| item["id"].as_str().map(str::to_owned))
            .collect::<Option<BTreeSet<_>>>()
    };
    let node_ids = ids(nodes)?;
    let change_ids = ids(changes)?;
    let mut edges = Vec::new();
    let mut unmapped = Vec::new();
    let mut unsupported = Vec::new();
    let mut stale = Vec::new();
    let resolve = coordinate_resolver(facts);
    for owner in nodes.iter().chain(changes) {
        let id = owner["id"].as_str()?;
        let coordinate = format!("semantic:{id}");
        let refs = source_refs(owner)?;
        let change = change_ids.contains(id);
        if change {
            unsupported.push(issue("semantic", id, "change", "control_support_artifact"));
        } else {
            if owner["appliesAtLevel"].is_null() {
                unmapped.push(issue(
                    "semantic",
                    id,
                    owner["kind"].as_str()?,
                    "applies_at_level_missing",
                ));
            }
            for relation in owner["relations"].as_array()? {
                let target = relation["to"].as_str()?;
                if node_ids.contains(target) {
                    edges.push(edge(
                        &coordinate,
                        &format!("semantic:{target}"),
                        relation["kind"].as_str()?,
                        refs.clone(),
                    ));
                } else if !change_ids.contains(target) {
                    unmapped.push(issue(
                        "semantic",
                        target,
                        "relation_target",
                        &format!("missing_target_for:{id}"),
                    ));
                }
            }
        }
        for link in owner["repositoryLinks"].as_array()? {
            let reference = link["ref"].as_str()?;
            let kind = format!("repository_link:{}", link["kind"].as_str()?);
            match resolve(link) {
                Err(mut failure) => {
                    unmapped.push(issue("repo", reference, &kind, failure["reason"].as_str()?));
                    failure["ownerId"] = json!(id);
                    failure["link"] = link.clone();
                    stale.push(failure);
                }
                Ok(_) if change => {}
                Ok(targets) if targets.is_empty() => {
                    unsupported.push(issue(
                        "repo",
                        reference,
                        &kind,
                        &format!("resolved_non_coordinate_fact_for:{id}"),
                    ));
                }
                Ok(targets) => {
                    for target in targets {
                        edges.push(edge(
                            &format!("repo:{target}"),
                            &coordinate,
                            &kind,
                            refs.clone(),
                        ));
                    }
                }
            }
        }
    }
    stale.sort_by(|left, right| {
        let key = |item: &Value| {
            format!(
                "{}\0{}\0{}",
                item["ownerId"].as_str().unwrap_or_default(),
                item["link"]["kind"].as_str().unwrap_or_default(),
                item["link"]["ref"].as_str().unwrap_or_default()
            )
        };
        utf16(&key(left), &key(right))
    });
    let mut graph = project_declarations(facts, nodes, edges)?;
    graph["unmapped"] = canonical_issues(unmapped);
    graph["unsupported"] = canonical_issues(unsupported);
    graph["staleLinks"] = Value::Array(stale);
    graph["danglingReferences"] = Value::Array(dangling_references(nodes, changes));
    Some(graph)
}
