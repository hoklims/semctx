use std::collections::BTreeSet;
use std::path::Path;

use semctx_canonical::canonical_json;
use serde_json::{Map, Value, json};

use super::control_explain::{query_seal, stable_sql_facts};

pub(crate) fn report(root: &Path) -> Option<Value> {
    let status = crate::mcp_read_only::unavailable_control_status(root)
        .or_else(|| crate::index_read::mcp_status(root));
    #[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
    let status = status.or_else(|| crate::verify_clean::sql_v2::stale_status(root));
    let (freshness, payload) = match status {
        Some(status) => {
            let freshness = json!({
                "verdict":status["verdict"], "reasons":status["reasons"],
                "seal":query_seal(&status["freshnessSeal"])?,
            });
            if status["canRunHighRiskControl"] != true {
                (freshness, Value::Null)
            } else {
                let graph = match status["verdict"].as_str()? {
                    "FRESH" => {
                        if let Some(rows) = stable_sql_facts(root, &status) {
                            project(&rows, None)?
                        } else {
                            project_general_repository(root)?
                        }
                    }
                    #[cfg(unix)]
                    "DIRTY_KNOWN" => dirty_sql_graph(root, &status)
                        .or_else(|| project_general_repository(root))?,
                    #[cfg(not(unix))]
                    "DIRTY_KNOWN" => project_general_repository(root)?,
                    _ => return None,
                };
                (freshness, graph)
            }
        }
        None => authored(root).or_else(|| general_control_graph(root))?,
    };
    let refused = payload.is_null();
    Some(json!({
        "schemaVersion":1, "kind":"coordinate_graph", "freshness":freshness,
        "terminalStatus":if refused { "refused" } else { "success" },
        "reasonCodes":if refused { vec!["INDEX_STALE"] } else { vec![] },
        "payload":payload,
    }))
}

fn project_general_repository(root: &Path) -> Option<Value> {
    let snapshot = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root).ok()?;
    let rows = semctx_index_snapshot::decode_repository_facts(snapshot).ok()?;
    project(&rows, None)
}

fn general_control_graph(root: &Path) -> Option<(Value, Value)> {
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    {
        let status = crate::index_repository::status::observe(root).ok()?;
        let freshness = json!({
            "verdict": status["verdict"],
            "reasons": status["reasons"],
            "seal": query_seal(&status["freshnessSeal"])?,
        });
        if status["canRunHighRiskControl"] != true {
            return Some((freshness, Value::Null));
        }
        let graph = project_general_repository(root)?;
        Some((freshness, graph))
    }
    #[cfg(not(all(feature = "native-only", any(unix, windows))))]
    {
        let _ = root;
        None
    }
}

#[cfg(unix)]
fn dirty_sql_graph(root: &Path, status: &Value) -> Option<Value> {
    let (rows, hunk_index) = crate::index_read::sealed_dirty_sql_graph_inputs(root, status)?;
    let [hunk] = hunk_index["hunks"].as_array()?.as_slice() else {
        return None;
    };
    let path = hunk["normalizedPath"].as_str()?;
    if !path.ends_with(".sql") {
        return None;
    }
    let identity = hunk["identity"].as_str()?;
    let line = hunk["newRange"]["start"].as_u64()?;
    let mut graph = project(&rows, None)?;
    graph["nodes"].as_array_mut()?.push(json!({
        "id":identity,"plane":"observed","sourceId":identity,"sourceKind":"observed_diff_hunk",
        "appliesAtLevel":0,"category":"syntax","label":format!("{path}:{line}"),
        "epistemicStatus":"statically_observed","references":[identity],
        "metadata":{"normalizedPath":path,"repositoryIdentity":hunk["repositoryIdentity"]},
    }));
    graph["coverage"][0]["categories"] = json!(["syntax"]);
    graph["coverage"][0]["coordinateIds"] = json!([identity]);
    Some(graph)
}

pub(super) fn authored(root: &Path) -> Option<(Value, Value)> {
    if let Some(observed) = crate::semantic_slice::trace::sealed_goal(root, |_| true) {
        return Some((
            json!({"verdict":"FRESH","reasons":[],"seal":query_seal(&observed.seal)?}),
            project(&observed.rows, Some(&observed.goal))?,
        ));
    }
    let observed = crate::semantic_slice::refinement::observe(root)?;
    let seal = query_seal(&observed.seal)?;
    if observed.stale {
        return Some((
            json!({"verdict":"STALE","reasons":["HEAD_MISMATCH"],"seal":seal}),
            Value::Null,
        ));
    }
    let mut graph = project_goals(&observed.rows, &observed.goals)?;
    let digest = observed.relation["evidenceRefs"][0]["digest"]["value"].as_str()?;
    graph["verifiedEvidenceDigests"] = json!([format!("sha256:{digest}")]);
    graph["refinementRelations"] = json!([observed.relation]);
    Some((json!({"verdict":"FRESH","reasons":[],"seal":seal}), graph))
}

pub(crate) fn project(rows: &Value, goal: Option<&Value>) -> Option<Value> {
    project_goals(rows, goal.map_or(&[], std::slice::from_ref))
}

fn project_goals(rows: &Value, goals: &[Value]) -> Option<Value> {
    let mut nodes = rows["graph"]["nodes"]
        .as_array()?
        .iter()
        .map(repository_node)
        .collect::<Option<Vec<_>>>()?;
    let ids = nodes
        .iter()
        .filter_map(|node| node["id"].as_str())
        .collect::<BTreeSet<_>>();
    let mut edges = Vec::new();
    for edge in rows["graph"]["edges"].as_array()? {
        let from = format!("repo:{}", edge["from"].as_str()?);
        let to = format!("repo:{}", edge["to"].as_str()?);
        if ids.contains(from.as_str()) && ids.contains(to.as_str()) {
            let relation = edge["kind"].as_str()?;
            let mut references = evidence_refs(edge)?;
            references.dedup();
            let key = format!(
                "{from}\0{to}\0{relation}\0{relation}\0{}",
                references.join("\u{1}")
            );
            edges.push((
                key,
                json!({
                    "from":from,"to":to,"relation":relation,"sourceRelation":relation,
                    "evidenceRefs":references,
                }),
            ));
        }
    }
    edges.sort_by(|left, right| utf16(&left.0, &right.0));
    edges.dedup_by(|left, right| left.0 == right.0);
    for goal in goals {
        nodes.push(semantic_node(goal)?);
    }
    nodes.sort_by(|left, right| {
        utf16(
            left["id"].as_str().unwrap_or_default(),
            right["id"].as_str().unwrap_or_default(),
        )
    });
    let coverage: Vec<_> = (0..=6).map(|level| {
        let mapped: Vec<_> = nodes.iter().filter(|node| node["appliesAtLevel"] == level).collect();
        json!({"level":level, "categories":mapped.iter().map(|node| &node["category"]).collect::<Vec<_>>(),
            "coordinateIds":mapped.iter().map(|node| &node["id"]).collect::<Vec<_>>()})
    }).collect();
    Some(json!({
        "schemaVersion":2, "nodes":nodes, "structuralEdges":edges.into_iter().map(|(_,edge)| edge).collect::<Vec<_>>(),
        "refinementRelations":[], "verifiedEvidenceDigests":[], "mapping":[],
        "coverage":coverage, "unsupported":[], "unmapped":[], "staleLinks":[],
        "danglingReferences":[], "compatibilityNormalization":[],
    }))
}

fn repository_node(node: &Value) -> Option<Value> {
    let id = node["id"].as_str()?;
    let mut metadata: Vec<_> = node["metadata"].as_object()?.iter().collect();
    metadata.sort_by(|left, right| utf16(left.0, right.0));
    let metadata = metadata
        .into_iter()
        .map(|(key, value)| Some((key.clone(), Value::String(metadata_string(value)?))))
        .collect::<Option<Map<String, Value>>>()?;
    Some(json!({
        "id":format!("repo:{id}"), "plane":"repo", "sourceId":id, "sourceKind":node["kind"],
        "appliesAtLevel":null,"category":null,"label":node["name"],"epistemicStatus":"statically_observed",
        "references":evidence_refs(node)?,"metadata":metadata,
    }))
}

fn semantic_node(node: &Value) -> Option<Value> {
    let id = node["id"].as_str()?;
    let epistemic = match (node["status"].as_str()?, node["provenance"].as_str()?) {
        ("tested", _) => "test_observed",
        ("statically_verified", _) => "statically_observed",
        ("runtime_verified", _) => "dynamically_observed",
        (_, "author") => "human_declared",
        (_, "derived") => "statically_observed",
        _ => "llm_inferred",
    };
    let mut references = node["sourceRefs"]
        .as_array()?
        .iter()
        .map(|reference| {
            Some(format!(
                "{}:{}",
                reference["file"].as_str()?,
                reference["line"].as_u64()?
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    references.sort_by(|left, right| utf16(left, right));
    Some(json!({
        "id":format!("semantic:{id}"), "plane":"semantic", "sourceId":id, "sourceKind":"goal",
        "appliesAtLevel":node["appliesAtLevel"],"category":if node["appliesAtLevel"] == 6 { "strategy" } else { "goal" },
        "label":node["statement"], "epistemicStatus":epistemic, "references":references,
    }))
}

fn metadata_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Null | Value::Bool(_) | Value::Number(_) => canonical_json(value).ok(),
        Value::Array(values) => Some(
            values
                .iter()
                .map(|value| {
                    if value.is_null() {
                        Some(String::new())
                    } else {
                        metadata_string(value)
                    }
                })
                .collect::<Option<Vec<_>>>()?
                .join(","),
        ),
        Value::Object(_) => None,
    }
}

fn evidence_refs(item: &Value) -> Option<Vec<String>> {
    let mut refs = item["evidence"]
        .as_array()?
        .iter()
        .map(|evidence| {
            let file = evidence["filePath"].as_str()?;
            Some(
                match evidence["startLine"].as_u64().filter(|line| *line > 0) {
                    Some(line) => format!("{file}:{line}"),
                    None => file.to_owned(),
                },
            )
        })
        .collect::<Option<Vec<_>>>()?;
    refs.sort_by(|left, right| utf16(left, right));
    Some(refs)
}

fn utf16(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}
