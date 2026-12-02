mod acquire;
mod analyze;
mod preview;
mod sidecar;

pub use acquire::{CapturedSources, capture_typescript_sources};
pub use analyze::analyze_typescript_root;
pub use preview::{
    analyze_typescript_preview, analyze_typescript_preview_snapshot,
    observe_typescript_preview_snapshot,
};

use context_scoring::compute_confidence;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use unicode_normalization::UnicodeNormalization;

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

fn evidence_id(reference: &Value) -> Result<String, String> {
    let source_kind = text(reference, "sourceKind")?;
    if !matches!(source_kind, "code" | "test") {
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

fn slug(statement: &str) -> String {
    let ascii: String = statement
        .to_lowercase()
        .nfkd()
        .filter(char::is_ascii)
        .collect();
    let mut slug = ascii
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        slug.push_str("empty");
    }
    slug.truncate(40);
    slug
}

#[derive(Clone, Copy)]
enum ClaimKind {
    Behavior,
    Contract,
}

fn build_claim(kind: ClaimKind, statement: String, subjects: &[&Value]) -> Result<Value, String> {
    let (kind, status, authority, freshness, tags) = match kind {
        ClaimKind::Behavior => ("behavior", "tested", 0.85, 0.85, &["behavior"][..]),
        ClaimKind::Contract => (
            "contract",
            "statically_verified",
            0.95,
            0.9,
            &["contract", "exported"][..],
        ),
    };
    let subjects_ids = subjects
        .iter()
        .map(|subject| text(subject, "id"))
        .collect::<Result<Vec<_>, _>>()?;
    let hash = format!("{}::{statement}", subjects_ids.join("|"))
        .encode_utf16()
        .fold(0x811c9dc5u32, |hash, unit| {
            (hash ^ u32::from(unit)).wrapping_mul(0x01000193)
        });
    let mut source_kinds = BTreeSet::new();
    let mut evidence_seen = BTreeSet::new();
    let mut evidence_ids = Vec::new();
    for subject in subjects {
        for reference in evidence_references(subject)? {
            source_kinds.insert(text(reference, "sourceKind")?);
            let id = evidence_id(reference)?;
            if evidence_seen.insert(id.clone()) {
                evidence_ids.push(id);
            }
        }
    }
    let mut subjects_seen = BTreeSet::new();
    let subject_node_ids = subjects_ids
        .into_iter()
        .filter(|id| subjects_seen.insert(*id))
        .collect::<Vec<_>>();
    Ok(json!({
        "id": format!("claim:{kind}:{}-{hash:08x}", slug(&statement)),
        "kind": kind,
        "statement": statement,
        "subjectNodeIds": subject_node_ids,
        "evidenceIds": evidence_ids,
        "authority": authority,
        "freshness": freshness,
        "confidence": compute_confidence(authority, freshness, source_kinds.len() as f64)?,
        "verificationStatus": status,
        "tags": tags,
    }))
}

fn ordered_rows<'a>(rows: impl IntoIterator<Item = (&'a str, Value)>) -> Vec<Value> {
    let mut keyed: Vec<_> = rows.into_iter().collect();
    keyed.sort_by(|(left, _), (right, _)| left.encode_utf16().cmp(right.encode_utf16()));
    keyed.into_iter().map(|(_, row)| row).collect()
}

pub fn project_ordinary_facts(input: impl Read) -> Result<Value, String> {
    let batch: CapturedBatch = serde_json::from_reader(input).map_err(|error| error.to_string())?;
    project_batch(batch)
}

pub(crate) fn project_ordinary_value(input: &Value) -> Result<Value, String> {
    let batch = CapturedBatch::deserialize(input).map_err(|error| error.to_string())?;
    project_batch(batch)
}

fn project_batch(batch: CapturedBatch) -> Result<Value, String> {
    if batch.schema_version != 1
        || batch.profile != "ordinary"
        || batch.terminal != "complete"
        || !batch.complete
    {
        return Err("ordinary complete schema-v1 batch required".into());
    }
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
            let id = evidence_id(reference)?;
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
    let mut coverage: BTreeMap<&str, Vec<(&str, &Value)>> = BTreeMap::new();
    for (id, edge) in &edges {
        let from = text(edge, "from")?;
        let to = text(edge, "to")?;
        let (Some(source), Some(target)) = (nodes.get(from), nodes.get(to)) else {
            return Err("missing graph endpoint".into());
        };
        if edge["kind"] == "covers" {
            if source["kind"] != "test" {
                return Err("invalid coverage source".into());
            }
            coverage.entry(from).or_default().push((id, target));
        }
    }
    let mut claims = BTreeMap::new();
    for (id, node) in &nodes {
        let kind = text(node, "kind")?;
        let name = text(node, "name")?;
        let claim = match kind {
            "interface" | "type" if node["exported"] == true => build_claim(
                ClaimKind::Contract,
                format!("Exported {kind} \"{name}\" is a public, compiler-enforced contract."),
                &[node],
            )?,
            "test" => {
                let Some(targets) = coverage.get_mut(id) else {
                    continue;
                };
                targets
                    .sort_by(|(left, _), (right, _)| left.encode_utf16().cmp(right.encode_utf16()));
                let subjects = std::iter::once(*node)
                    .chain(targets.iter().map(|(_, node)| *node))
                    .collect::<Vec<_>>();
                build_claim(
                    ClaimKind::Behavior,
                    format!("Behaviour covered by test {name}."),
                    &subjects,
                )?
            }
            "repository" | "module" | "function" | "class" | "interface" | "type" | "enum" => {
                continue;
            }
            _ => return Err(format!("unsupported node kind {kind}")),
        };
        claims.insert(text(&claim, "id")?.to_owned(), claim);
    }
    Ok(json!({
        "graph": {
            "nodes": ordered_rows(nodes.into_iter().map(|(id, row)| (id, row.clone()))),
            "edges": ordered_rows(edges.into_iter().map(|(id, row)| (id, row.clone()))),
        },
        "evidence": ordered_rows(evidence.iter().map(|(id, row)| (id.as_str(), row.clone()))),
        "claims": ordered_rows(claims.iter().map(|(id, row)| (id.as_str(), row.clone()))),
    }))
}
