mod acquire;
mod analyze;
mod claims;
mod native_analysis;
mod preview;
mod protocol;
mod sidecar;

pub use acquire::{CapturedSources, capture_typescript_sources};
pub use analyze::analyze_typescript_root;
pub use claims::build_claims;
pub use native_analysis::{
    CapturedAnalysisInputs, ExtractedAnalysis, PinnedPreview, capture_native_analysis_inputs,
    extract_native_analysis,
};
pub use preview::{
    analyze_typescript_preview, analyze_typescript_preview_snapshot,
    observe_typescript_preview_snapshot,
};
pub use protocol::preview_protocol;

use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read;

#[derive(Deserialize)]
struct CapturedBatch {
    schema_version: u32,
    profile: String,
    terminal: String,
    complete: bool,
    facts: Vec<Fact>,
}

#[derive(Deserialize)]
#[serde(tag = "record", rename_all = "snake_case")]
enum Fact {
    Node { payload: Value },
    Edge { payload: Value },
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key].as_str().ok_or_else(|| format!("missing {key}"))
}

fn evidence_references(value: &Value) -> Result<&[Value], String> {
    value["evidence"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "missing evidence".into())
}

fn evidence_line(reference: &Value, key: &str) -> Result<u64, String> {
    match reference.get(key) {
        None => Ok(0),
        Some(value) => value
            .as_u64()
            .filter(|line| *line > 0)
            .ok_or_else(|| format!("invalid {key}")),
    }
}

fn evidence_id(reference: &Value, structural: bool) -> Result<String, String> {
    let source_kind = text(reference, "sourceKind")?;
    if !(matches!(source_kind, "code" | "test") || structural && source_kind == "document") {
        return Err("unsupported evidence kind".into());
    }
    let path = text(reference, "filePath")?.replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    let start = evidence_line(reference, "startLine")?;
    let end = evidence_line(reference, "endLine")?;
    if path.contains([':', '\0'])
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
        || (end != 0 && (start == 0 || end < start))
    {
        return Err("invalid evidence location".into());
    }
    Ok(format!("ev:{source_kind}:{path}:{start}:{end}"))
}

fn ordered_rows<'a>(rows: impl IntoIterator<Item = (&'a str, Value)>) -> Vec<Value> {
    let mut keyed: Vec<_> = rows.into_iter().collect();
    keyed.sort_by(|(left, _), (right, _)| left.encode_utf16().cmp(right.encode_utf16()));
    keyed.into_iter().map(|(_, row)| row).collect()
}

pub fn project_ordinary_facts(input: impl Read) -> Result<Value, String> {
    let batch: CapturedBatch = serde_json::from_reader(input).map_err(|error| error.to_string())?;
    project_batch(batch, false)
}

pub(crate) fn project_ordinary_value(input: &Value) -> Result<Value, String> {
    let batch = CapturedBatch::deserialize(input).map_err(|error| error.to_string())?;
    project_batch(batch, false)
}

fn project_batch(batch: CapturedBatch, bound_sources: bool) -> Result<Value, String> {
    if batch.schema_version != 1
        || batch.profile != "ordinary"
        || batch.terminal != "complete"
        || !batch.complete
    {
        return Err("ordinary complete schema-v1 batch required".into());
    }
    project_rows(batch, bound_sources)
}

fn project_rows(batch: CapturedBatch, bound_sources: bool) -> Result<Value, String> {
    let mut nodes = BTreeMap::new();
    let mut edges = BTreeMap::new();
    let mut evidence = BTreeMap::new();
    for fact in &batch.facts {
        let (target, payload) = match fact {
            Fact::Node { payload } => (&mut nodes, payload),
            Fact::Edge { payload } => (&mut edges, payload),
        };
        let id = text(payload, "id")?;
        if target.insert(id, payload).is_some() {
            return Err(format!("duplicate fact {id}"));
        }
        for reference in evidence_references(payload)? {
            let id = evidence_id(reference, false)?;
            let mut item = reference.clone();
            item["id"] = json!(id);
            match evidence.entry(id) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(item);
                }
                std::collections::btree_map::Entry::Occupied(slot) if slot.get() == &item => {}
                _ => return Err("conflicting evidence".into()),
            }
        }
    }
    for edge in edges.values() {
        let from = text(edge, "from")?;
        let to = text(edge, "to")?;
        let (Some(source), Some(_)) = (nodes.get(from), nodes.get(to)) else {
            return Err("missing graph endpoint".into());
        };
        if edge["kind"] == "covers" && source["kind"] != "test" {
            return Err("invalid coverage source".into());
        }
    }
    for node in nodes.values() {
        let kind = text(node, "kind")?;
        text(node, "name")?;
        let marker = matches!(
            kind,
            "capability" | "invariant" | "contract" | "risk" | "bounded_context"
        );
        let ordinary = matches!(
            kind,
            "repository" | "module" | "function" | "class" | "interface" | "type" | "enum" | "test"
        );
        if !(ordinary || bound_sources && marker) {
            return Err(format!("unsupported node kind {kind}"));
        }
    }
    let graph = json!({
        "nodes": ordered_rows(nodes.into_iter().map(|(id, row)| (id, row.clone()))),
        "edges": ordered_rows(edges.into_iter().map(|(id, row)| (id, row.clone()))),
    });
    let claims = claims::projected_claims(&graph, bound_sources)?;
    Ok(json!({
        "graph": graph,
        "evidence": ordered_rows(evidence.iter().map(|(id, row)| (id.as_str(), row.clone()))),
        "claims": claims,
    }))
}
