use std::collections::BTreeSet;
use std::path::Path;

use semctx_canonical::canonical_json;
use serde_json::{Map, Value, json};

use super::control_explain::{query_seal, stable_sql_facts};

#[cfg(all(feature = "native-only", any(unix, windows)))]
#[path = "control_graph/general.rs"]
mod general;
#[cfg(all(feature = "native-only", any(unix, windows)))]
#[path = "control_graph/refinement.rs"]
mod refinement;

pub(crate) fn report(root: &Path) -> Option<Value> {
    report_with_general(root, false)
}

pub(crate) fn descriptive_report(root: &Path) -> Option<Value> {
    report_with_general(root, true)
}

fn report_with_general(root: &Path, allow_general_refinements: bool) -> Option<Value> {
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
                            project_specialized_repository(root, &status)?
                        }
                    }
                    "DIRTY_KNOWN" => dirty_sql_graph(root, &status)
                        .or_else(|| dirty_rust_graph(root, &status))
                        .or_else(|| project_specialized_repository(root, &status))?,
                    _ => return None,
                };
                (freshness, graph)
            }
        }
        None => match authored(root) {
            Some(authored) => authored,
            None => {
                return if allow_general_refinements {
                    general_control_graph_descriptive(root)
                } else {
                    general_control_graph(root)
                };
            }
        },
    };
    Some(envelope(freshness, payload, "INDEX_STALE"))
}

fn envelope(freshness: Value, payload: Value, refusal: &str) -> Value {
    let refused = payload.is_null();
    json!({
        "schemaVersion":1, "kind":"coordinate_graph", "freshness":freshness,
        "terminalStatus":if refused { "refused" } else { "success" },
        "reasonCodes":if refused { vec![refusal] } else { vec![] },
        "payload":payload,
    })
}

fn project_specialized_repository(root: &Path, status: &Value) -> Option<Value> {
    let snapshot = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root).ok()?;
    let rows = semctx_index_snapshot::decode_repository_facts(snapshot).ok()?;
    let seal = &status["freshnessSeal"];
    if semctx_index_publication::repository_facts_hash(&rows).ok()? != seal["repositoryGraphHash"]
        || crate::index_read::mcp_status(root).as_ref() != Some(status)
    {
        return None;
    }
    project(&rows, None)
}

pub(super) fn general_control_graph(root: &Path) -> Option<Value> {
    general_control_graph_inner(root, false)
}

fn general_control_graph_descriptive(root: &Path) -> Option<Value> {
    general_control_graph_inner(root, true)
}

fn general_control_graph_inner(root: &Path, allow_refinements: bool) -> Option<Value> {
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    {
        let (status, inputs) = crate::index_repository::status::observe_graph(root).ok()?;
        let attestation_hash = inputs
            .as_ref()
            .and_then(|input| input.attestation_set_hash.as_deref());
        let freshness = json!({
            "verdict": status["verdict"],
            "reasons": status["reasons"],
            "seal": super::control_explain::query_seal_with_attestations(&status["freshnessSeal"], attestation_hash)?,
        });
        if status["canRunHighRiskControl"] != true {
            return Some(envelope(freshness, Value::Null, "INDEX_STALE"));
        }
        let inputs = inputs?;
        // The general index seals declarations, not the evidence for refinement.
        // Only authored() or the descriptive graph entry point verifies that evidence.
        if !inputs.model["refinementRelations"].as_array()?.is_empty() {
            if !allow_refinements {
                return Some(envelope(freshness, Value::Null, "ATTESTATION_UNBOUND"));
            }
            let Some(graph) = refinement::verify_and_project(root, &status, &inputs) else {
                return Some(envelope(freshness, Value::Null, "ATTESTATION_UNBOUND"));
            };
            return Some(envelope(freshness, graph, "INDEX_STALE"));
        }
        let graph = general::project(&inputs.facts, &inputs.model)?;
        Some(envelope(freshness, graph, "INDEX_STALE"))
    }
    #[cfg(not(all(feature = "native-only", any(unix, windows))))]
    {
        let _ = (root, allow_refinements);
        None
    }
}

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

fn dirty_rust_graph(root: &Path, status: &Value) -> Option<Value> {
    let config = crate::index_repository::load_config_json(root)?;
    if config["version"] != 2 || config["languages"]["rust"] != "on" {
        return None;
    }
    let snapshot = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root).ok()?;
    let rows = semctx_index_snapshot::decode_repository_facts(snapshot).ok()?;
    let seal = &status["freshnessSeal"];
    if semctx_index_publication::repository_facts_hash(&rows).ok()? != seal["repositoryGraphHash"] {
        return None;
    }
    let head = seal["indexedHeadCommit"]
        .as_str()
        .or_else(|| seal["headAtCapture"].as_str())?;
    let diff = crate::semantic_slice::verify::reconciliation::reconcile_dirty::capture_rust_dirty_diff(root, head)?;
    let hunks = diff["hunks"].as_array()?;
    let mut graph = project(&rows, None)?;
    let mut hunk_ids = Vec::new();
    for hunk in hunks {
        let path = hunk["normalizedPath"].as_str()?;
        if !path.ends_with(".rs") {
            continue;
        }
        let identity = hunk["identity"].as_str()?;
        let line = hunk["newRange"]["start"].as_u64()?;
        graph["nodes"].as_array_mut()?.push(json!({
            "id": identity,
            "plane": "observed",
            "sourceId": identity,
            "sourceKind": "observed_diff_hunk",
            "appliesAtLevel": 0,
            "category": "syntax",
            "label": format!("{path}:{line}"),
            "epistemicStatus": "statically_observed",
            "references": [identity],
            "metadata": {
                "normalizedPath": path,
                "repositoryIdentity": hunk["repositoryIdentity"],
            },
        }));
        hunk_ids.push(identity.to_owned());
    }
    if hunk_ids.is_empty() {
        return None;
    }
    graph["nodes"].as_array_mut()?.sort_by(|left, right| {
        utf16(
            left["id"].as_str().unwrap_or_default(),
            right["id"].as_str().unwrap_or_default(),
        )
    });
    hunk_ids.sort_by(|left, right| utf16(left, right));
    hunk_ids.dedup();
    graph["coverage"][0]["categories"] = json!(["syntax"]);
    graph["coverage"][0]["coordinateIds"] = json!(hunk_ids);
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
    project_declarations(rows, goals, Vec::new())
}

fn edge(from: &str, to: &str, relation: &str, mut references: Vec<String>) -> (String, Value) {
    references.dedup();
    let key = format!(
        "{from}\0{to}\0{relation}\0{relation}\0{}",
        references.join("\u{1}")
    );
    (
        key,
        json!({
            "from":from,"to":to,"relation":relation,"sourceRelation":relation,
            "evidenceRefs":references,
        }),
    )
}

fn project_declarations(
    rows: &Value,
    declarations: &[Value],
    mut edges: Vec<(String, Value)>,
) -> Option<Value> {
    let mut nodes = rows["graph"]["nodes"]
        .as_array()?
        .iter()
        .map(repository_node)
        .collect::<Option<Vec<_>>>()?;
    let ids = nodes
        .iter()
        .filter_map(|node| node["id"].as_str())
        .collect::<BTreeSet<_>>();
    for source in rows["graph"]["edges"].as_array()? {
        let from = format!("repo:{}", source["from"].as_str()?);
        let to = format!("repo:{}", source["to"].as_str()?);
        if ids.contains(from.as_str()) && ids.contains(to.as_str()) {
            edges.push(edge(
                &from,
                &to,
                source["kind"].as_str()?,
                evidence_refs(source)?,
            ));
        }
    }
    edges.sort_by(|left, right| utf16(&left.0, &right.0));
    edges.dedup_by(|left, right| left.0 == right.0);
    for declaration in declarations {
        nodes.push(semantic_node(declaration)?);
    }
    nodes.sort_by(|left, right| {
        utf16(
            left["id"].as_str().unwrap_or_default(),
            right["id"].as_str().unwrap_or_default(),
        )
    });
    let coverage: Vec<_> = (0..=6).map(|level| {
        let mapped: Vec<_> = nodes.iter().filter(|node| node["appliesAtLevel"] == level).collect();
        json!({"level":level, "categories":mapped.iter().filter_map(|node| node["category"].as_str()).collect::<BTreeSet<_>>(),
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
    let kind = node["kind"].as_str()?;
    let category = match (kind, node["appliesAtLevel"].as_u64()) {
        (_, None) => None,
        ("goal", Some(6)) => Some("strategy"),
        ("goal" | "invariant" | "decision", _) => Some(kind),
        (_, Some(level)) => Some(
            *[
                "syntax",
                "code_entity",
                "bounded_context",
                "capability",
                "policy",
                "goal",
                "strategy",
            ]
            .get(level as usize)?,
        ),
    };
    let epistemic = match (node["status"].as_str()?, node["provenance"].as_str()?) {
        ("tested", _) => "test_observed",
        ("statically_verified", _) => "statically_observed",
        ("runtime_verified", _) => "dynamically_observed",
        (_, "author") => "human_declared",
        (_, "derived") => "statically_observed",
        _ => "llm_inferred",
    };
    let mut coordinate = json!({
        "id":format!("semantic:{id}"), "plane":"semantic", "sourceId":id, "sourceKind":kind,
        "appliesAtLevel":node["appliesAtLevel"],"category":category,
        "label":node["statement"], "epistemicStatus":epistemic, "references":source_refs(node)?,
    });
    if let Some(metadata) = node.get("metadata") {
        let mut entries: Vec<_> = metadata.as_object()?.iter().collect();
        entries.sort_by(|left, right| utf16(left.0, right.0));
        coordinate["metadata"] = Value::Object(
            entries
                .into_iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        );
    }
    Some(coordinate)
}

fn source_refs(node: &Value) -> Option<Vec<String>> {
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
    Some(references)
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
        Value::Object(_) => canonical_json(value).ok(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_handles_rust_nodes_with_object_metadata_deterministically() {
        let rows = json!({
            "graph": {
                "nodes": [
                    {
                        "id": "sym:function:domain/src/reservation.rs:confirm",
                        "kind": "function",
                        "name": "confirm",
                        "evidence": [{"filePath": "domain/src/reservation.rs", "startLine": 12}],
                        "metadata": {"language": "rust", "span": {"start": 10, "end": 20}},
                    },
                    {
                        "id": "sym:type:domain/src/reservation.rs:Booking",
                        "kind": "type",
                        "name": "Booking",
                        "evidence": [{"filePath": "domain/src/reservation.rs", "startLine": 3}],
                        "metadata": {"language": "rust", "exported": true},
                    }
                ],
                "edges": []
            },
            "evidence": [],
            "claims": []
        });
        let graph = project(&rows, None).expect("Rust object metadata must project cleanly");
        let ids: Vec<_> = graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            vec![
                "repo:sym:function:domain/src/reservation.rs:confirm",
                "repo:sym:type:domain/src/reservation.rs:Booking",
            ]
        );
    }
}
