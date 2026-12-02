use std::path::Path;

use semctx_index_snapshot::{
    ReadinessError, decode_sql_facts, read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};

use crate::semantic_check::compare_semantic_text;
use crate::semantic_slice::{Model, ObservedModel, string, strings, values};

const CHANGE_REF_FIELDS: [(&str, &str); 4] = [
    ("serves", "serves"),
    ("preserves", "preserves"),
    ("requiresEvidence", "requires_evidence"),
    ("openUnknowns", "unknown"),
];

pub(crate) fn mcp_report(root: &Path, id: &str) -> Option<Value> {
    match inspect_at(root, id) {
        Ok(report) => report,
        Err(ReadinessError::ConfigNotFound) => Some(json!({"readinessError":"CONFIG_NOT_FOUND"})),
        Err(ReadinessError::RepoNotIndexed) => Some(json!({"readinessError":"REPO_NOT_INDEXED"})),
        Err(ReadinessError::ConfigInvalid) => Some(json!({"readinessError":"CONFIG_INVALID"})),
        Err(_) => None,
    }
}

fn inspect_at(root: &Path, id: &str) -> Result<Option<Value>, ReadinessError> {
    let observed = match ObservedModel::read(root) {
        Ok(model) => model,
        Err(error) => return Ok(error.report()),
    };
    let snapshot = match read_checkpointed_index_health_snapshot(root) {
        Ok(snapshot) => snapshot,
        Err(error) if observed.still_matches(root) => return Err(error),
        Err(_) => return Ok(None),
    };
    let Ok(facts) = decode_sql_facts(snapshot) else {
        return Ok(None);
    };
    if values(&facts["graph"], "nodes").any(|node| string(node, "id").starts_with("sym:")) {
        return Ok(None);
    }
    let report = inspect(&observed.model, id, &facts);
    Ok(observed.still_matches(root).then_some(report))
}

fn inspect(model: &Model, id: &str, facts: &Value) -> Value {
    let node = model.nodes.get(id);
    let change = model.changes.get(id);
    let mut incoming = Vec::new();
    for node in model.nodes.values() {
        for relation in values(node, "relations").filter(|relation| relation["to"] == id) {
            incoming.push((string(node, "id"), string(relation, "kind")));
        }
    }
    for change in model.changes.values() {
        for (field, kind) in CHANGE_REF_FIELDS {
            if strings(change, field).any(|to| to == id) {
                incoming.push((string(change, "id"), kind));
            }
        }
    }
    incoming.sort_by(|(from_a, kind_a), (from_b, kind_b)| {
        compare_semantic_text(from_a, from_b).then_with(|| compare_semantic_text(kind_a, kind_b))
    });
    let mut links: Vec<_> = node
        .into_iter()
        .chain(change)
        .flat_map(|owner| values(owner, "repositoryLinks"))
        .collect();
    links.sort_by(|a, b| {
        compare_semantic_text(string(a, "kind"), string(b, "kind"))
            .then_with(|| compare_semantic_text(string(a, "ref"), string(b, "ref")))
    });
    let mut report = json!({"id":id,"found":node.or(change).is_some()});
    if let Some(node) = node {
        report["node"] = node.clone();
    }
    if let Some(change) = change {
        report["change"] = change.clone();
    }
    report["incoming"] = json!(
        incoming
            .into_iter()
            .map(|(from, field)| json!({"from":from,"field":field}))
            .collect::<Vec<_>>()
    );
    report["linkResolutions"] = json!(
        links
            .into_iter()
            .map(|link| resolve(id, link, facts))
            .collect::<Vec<_>>()
    );
    report
}

fn resolve(id: &str, link: &Value, facts: &Value) -> Value {
    let kind = string(link, "kind");
    let reference = string(link, "ref");
    let nodes = &facts["graph"];
    let missing = match kind {
        "file" if !values(nodes, "nodes").any(|node| node["filePath"] == reference) => Some((
            "path_absent",
            "no indexed file matches this path".to_owned(),
        )),
        "file" => None,
        "claim" if !values(facts, "claims").any(|claim| claim["id"] == reference) => {
            Some(("claim_absent", "claim id not found in the graph".to_owned()))
        }
        "claim" => None,
        "evidence" if !values(facts, "evidence").any(|evidence| evidence["id"] == reference) => {
            Some((
                "evidence_absent",
                "evidence id not found in the graph".to_owned(),
            ))
        }
        "evidence" => None,
        "symbol" => Some(symbol_refusal(reference)),
        _ if !values(nodes, "nodes").any(|node| node["id"] == reference) => Some((
            "node_absent",
            format!("{kind} node id not found in the graph"),
        )),
        _ => None,
    };
    match missing {
        Some((code, reason)) => {
            json!({"ownerId":id,"link":link,"resolved":false,"reason":reason,"reasonCode":code})
        }
        None => json!({"ownerId":id,"link":link,"resolved":true}),
    }
}

fn symbol_refusal(reference: &str) -> (&'static str, String) {
    let parts: Vec<_> = reference.split(':').take(6).collect();
    if let ["sym", kind, path, name, line] = parts.as_slice()
        && !kind.is_empty()
        && !path.is_empty()
        && !name.is_empty()
        && ascii_digits(line)
    {
        return (
            "symbol_gone",
            "deprecated line-bearing anchor names a symbol this repository no longer contains"
                .to_owned(),
        );
    }
    if let ["sym", kind, path, qualified] = parts.as_slice()
        && !kind.is_empty()
        && !path.is_empty()
        && let Some(last) = qualified.rsplit('.').next()
        && let Some((name, ordinal)) = last.rsplit_once('#')
        && !name.is_empty()
        && !name.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        && ascii_digits(ordinal)
    {
        return (
            "ambiguous",
            "a '#N' collision discriminator follows source order and is not an anchorable address"
                .to_owned(),
        );
    }
    (
        "symbol_gone",
        "symbol node id not found in the graph".to_owned(),
    )
}

fn ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}
