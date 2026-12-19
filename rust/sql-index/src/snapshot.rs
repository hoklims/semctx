use crate::facts::{IndexedLanguage, document_metadata};
use crate::identity::slugify;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Deserialize)]
pub(crate) struct SqlAnalysis {
    paths: Vec<String>,
    facts: Vec<Fact>,
}

#[derive(Deserialize)]
#[serde(tag = "factType", rename_all = "lowercase")]
enum Fact {
    Node {
        ordinal: usize,
        #[serde(flatten)]
        node: Node,
    },
    Edge {
        ordinal: usize,
        kind: String,
        from: String,
        to: String,
        evidence: Vec<SourceLine>,
        metadata: BTreeMap<String, Value>,
    },
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceLine {
    file_path: String,
    start_line: usize,
    source_kind: String,
}

impl SourceLine {
    fn id(&self) -> String {
        format!(
            "ev:{}:{}:{}:0",
            self.source_kind, self.file_path, self.start_line
        )
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    id: String,
    kind: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_path: Option<String>,
    evidence: Vec<SourceLine>,
    metadata: Map<String, Value>,
    tags: Vec<String>,
}

#[derive(Serialize)]
struct Edge {
    id: String,
    kind: String,
    from: String,
    to: String,
    evidence: Vec<SourceLine>,
    metadata: BTreeMap<String, Value>,
}

fn fnv1a(text: &str) -> u32 {
    text.encode_utf16().fold(0x811c9dc5, |hash, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(0x01000193)
    })
}

fn validate_path(path: &str) -> bool {
    IndexedLanguage::for_path(path).is_some()
        && !path.contains('\\')
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
        && Path::new(path)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

fn valid_evidence(source: &SourceLine, paths: &BTreeSet<&str>) -> bool {
    paths.contains(source.file_path.as_str())
        && IndexedLanguage::for_path(&source.file_path).is_some_and(|language| {
            source.source_kind == language.evidence_kind()
                && match language {
                    IndexedLanguage::Markdown => source.start_line == 1,
                    IndexedLanguage::Sql => source.start_line > 0,
                }
        })
}

fn ordinary_document(node: &Node, path: &str) -> bool {
    IndexedLanguage::for_path(path) == Some(IndexedLanguage::Markdown)
        && node.id == format!("doc:{path}")
        && node.evidence.iter().all(|source| source.file_path == path)
        && node.tags.is_empty()
}

fn file_edge(kind: &str, from: &str, to: &str, source: &SourceLine, repository: &str) -> bool {
    match IndexedLanguage::for_path(&source.file_path) {
        Some(IndexedLanguage::Markdown) => {
            from == format!("doc:{}", source.file_path) && kind == "belongs_to" && to == repository
        }
        Some(IndexedLanguage::Sql) => {
            from == format!("mig:{}", source.file_path)
                && (kind == "belongs_to" && to == repository
                    || kind == "related_to" && to.starts_with("inv:"))
        }
        None => false,
    }
}

fn merge_node(existing: &mut Node, incoming: Node) -> Result<(), &'static str> {
    if existing.kind != incoming.kind
        || existing.name != incoming.name
        || existing.file_path != incoming.file_path
    {
        return Err("SQL fact identity conflict");
    }
    existing.evidence.extend(incoming.evidence);
    for (key, value) in incoming.metadata {
        existing.metadata.entry(key).or_insert(value);
    }
    Ok(())
}

fn derive_claim(node: &Node) -> Result<Value, String> {
    let fallback = format!("Invariant: {}", node.name);
    let statement = node
        .metadata
        .get("statement")
        .and_then(Value::as_str)
        .unwrap_or(&fallback);
    let mut prefix = slugify(statement);
    prefix.truncate(40);
    let hash = fnv1a(&format!("{}::{statement}", node.id));
    let id = format!("claim:invariant:{prefix}-{hash:08x}");

    let (authority, freshness) = (0.4, 0.6);
    let confidence = context_scoring::compute_confidence(authority, freshness, 1.0)?;
    let mut seen = BTreeSet::new();
    let evidence_ids: Vec<_> = node
        .evidence
        .iter()
        .map(SourceLine::id)
        .filter(|id| seen.insert(id.clone()))
        .collect();
    Ok(json!({
        "id": id, "kind": "invariant", "statement": statement, "subjectNodeIds": [node.id],
        "evidenceIds": evidence_ids, "authority": authority, "freshness": freshness,
        "confidence": confidence, "verificationStatus": "inferred", "tags": ["invariant", "from-migration"]
    }))
}

fn short_edge_id(kind: &str, from: &str, to: &str) -> String {
    format!("edge:{kind}:{:08x}", fnv1a(&format!("{from}->{to}")))
}

fn disambiguate_edges(edges: &mut [Edge]) -> Result<(), Box<dyn std::error::Error>> {
    let mut counts = BTreeMap::<String, usize>::new();
    for edge in edges.iter() {
        *counts
            .entry(short_edge_id(&edge.kind, &edge.from, &edge.to))
            .or_default() += 1;
    }
    for edge in edges.iter_mut() {
        let short = short_edge_id(&edge.kind, &edge.from, &edge.to);
        edge.id = if counts.get(&short).copied().unwrap_or_default() > 1 {
            let digest = semctx_canonical::digest_canonical(&json!([
                "edge-v1", edge.kind, edge.from, edge.to
            ]))?;
            format!("{short}:{digest}")
        } else {
            short
        };
    }
    edges.sort_by(|left, right| crate::sidecar::compare_text(&left.id, &right.id));
    Ok(())
}

fn base_id(id: &str) -> &str {
    id.split_once(":sha256:").map_or(id, |(short, _)| short)
}

fn disambiguate_claim_rows(claims: &mut [Value]) -> Result<(), Box<dyn std::error::Error>> {
    let mut counts = BTreeMap::<String, usize>::new();
    for claim in claims.iter() {
        let id = claim["id"].as_str().ok_or("missing claim identity")?;
        *counts.entry(base_id(id).to_owned()).or_default() += 1;
    }
    let mut seen = BTreeSet::new();
    for claim in claims.iter_mut() {
        let short = base_id(claim["id"].as_str().ok_or("missing claim identity")?).to_owned();
        let resolved = if counts.get(&short).copied().unwrap_or_default() > 1 {
            let key = json!([
                "claim-v1",
                claim["kind"],
                claim["subjectNodeIds"],
                claim["statement"]
            ]);
            let digest = semctx_canonical::digest_canonical(&key)?;
            format!("{short}:{digest}")
        } else {
            short
        };
        if !seen.insert(resolved.clone()) {
            return Err("SQL and Markdown facts share a claim identity".into());
        }
        claim["id"] = json!(resolved);
    }
    claims.sort_by(|left, right| {
        crate::sidecar::compare_text(
            left["id"].as_str().unwrap_or_default(),
            right["id"].as_str().unwrap_or_default(),
        )
    });
    Ok(())
}

fn disambiguate_edge_rows(edges: &mut [Value]) -> Result<(), Box<dyn std::error::Error>> {
    let mut counts = BTreeMap::<String, usize>::new();
    for edge in edges.iter() {
        let kind = edge["kind"].as_str().ok_or("missing edge kind")?;
        let from = edge["from"].as_str().ok_or("missing edge source")?;
        let to = edge["to"].as_str().ok_or("missing edge target")?;
        *counts.entry(short_edge_id(kind, from, to)).or_default() += 1;
    }
    let mut seen = BTreeSet::new();
    for edge in edges.iter_mut() {
        let kind = edge["kind"].as_str().ok_or("missing edge kind")?;
        let from = edge["from"].as_str().ok_or("missing edge source")?;
        let to = edge["to"].as_str().ok_or("missing edge target")?;
        let existing_id = edge["id"].as_str().ok_or("missing edge identity")?;
        let short = short_edge_id(kind, from, to);
        let resolved = if counts.get(&short).copied().unwrap_or_default() > 1 {
            let digest = semctx_canonical::digest_canonical(&json!(["edge-v1", kind, from, to]))?;
            format!("{short}:{digest}")
        } else if existing_id.starts_with(&format!("{short}:sha256:")) {
            existing_id.to_owned()
        } else {
            short
        };
        if !seen.insert(resolved.clone()) {
            return Err(
                "SQL and Markdown facts share an identity outside the repository node".into(),
            );
        }
        edge["id"] = json!(resolved);
    }
    edges.sort_by(|left, right| {
        crate::sidecar::compare_text(
            left["id"].as_str().unwrap_or_default(),
            right["id"].as_str().unwrap_or_default(),
        )
    });
    Ok(())
}

pub(crate) fn assemble(
    root: &str,
    analysis: SqlAnalysis,
) -> Result<Value, Box<dyn std::error::Error>> {
    let name = Path::new(root)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("invalid repository root")?;
    let repository_id = format!("repo:{}", slugify(name));
    let paths: BTreeSet<_> = analysis.paths.iter().map(String::as_str).collect();
    if paths.len() != analysis.paths.len() || paths.iter().any(|path| !validate_path(path)) {
        return Err("invalid or duplicate selected path".into());
    }
    let mut nodes = BTreeMap::new();
    let mut edges = BTreeMap::<(String, String, String), Edge>::new();
    let mut evidence = BTreeMap::new();
    let mut artifacts = BTreeSet::new();
    nodes.insert(
        repository_id.clone(),
        Node {
            id: repository_id.clone(),
            kind: "repository".into(),
            name: name.into(),
            file_path: None,
            evidence: Vec::new(),
            metadata: Map::from_iter([("root".into(), json!(root))]),
            tags: Vec::new(),
        },
    );

    for (index, fact) in analysis.facts.into_iter().enumerate() {
        let (ordinal, sources) = match &fact {
            Fact::Node { ordinal, node } => (*ordinal, &node.evidence),
            Fact::Edge {
                ordinal, evidence, ..
            } => (*ordinal, evidence),
        };
        if ordinal != index + 1
            || sources.is_empty()
            || sources.iter().any(|source| !valid_evidence(source, &paths))
        {
            return Err("invalid fact evidence or ordinal".into());
        }
        for source in sources {
            let id = source.id();
            evidence.entry(id.clone()).or_insert_with(|| json!({
                "id": id, "filePath": source.file_path, "sourceKind": source.source_kind, "startLine": source.start_line
            }));
        }
        match fact {
            Fact::Node { mut node, .. } => {
                match (node.kind.as_str(), node.file_path.as_deref()) {
                    ("migration", Some(path))
                        if IndexedLanguage::for_path(path) == Some(IndexedLanguage::Sql)
                            && node.id == format!("mig:{path}")
                            && node.evidence.iter().all(|source| source.file_path == path)
                            && node.tags.is_empty()
                            && node.metadata.len() == 1
                            && node.metadata.get("tables").is_some_and(Value::is_string) =>
                    {
                        artifacts.insert(path.to_owned());
                    }
                    ("document", Some(path)) if ordinary_document(&node, path) => {
                        node.metadata = document_metadata(&node.metadata)
                            .ok_or("unsupported document metadata")?;
                        artifacts.insert(path.to_owned());
                    }
                    ("invariant", None)
                        if node.id == format!("inv:{}", slugify(&node.name))
                            && node
                                .evidence
                                .iter()
                                .all(|source| source.source_kind == "code")
                            && node.tags == ["from-migration"]
                            && node
                                .metadata
                                .iter()
                                .all(|(key, value)| key == "statement" && value.is_string()) => {}
                    _ => return Err("unsupported SQL or Markdown node".into()),
                }
                if let Some(existing) = nodes.get_mut(&node.id) {
                    merge_node(existing, node)?;
                } else {
                    nodes.insert(node.id.clone(), node);
                }
            }
            Fact::Edge {
                kind,
                from,
                to,
                evidence,
                metadata,
                ..
            } => {
                if !metadata.is_empty()
                    || !evidence
                        .iter()
                        .all(|source| file_edge(&kind, &from, &to, source, &repository_id))
                {
                    return Err("unsupported SQL or Markdown edge".into());
                }
                let tuple = (kind.clone(), from.clone(), to.clone());
                if let Some(existing) = edges.get_mut(&tuple) {
                    existing.evidence.extend(evidence);
                } else {
                    let id = short_edge_id(&kind, &from, &to);
                    edges.insert(
                        tuple,
                        Edge {
                            id,
                            kind,
                            from,
                            to,
                            evidence,
                            metadata,
                        },
                    );
                }
            }
        }
    }

    if artifacts
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != paths
        || edges
            .values()
            .any(|edge| !nodes.contains_key(&edge.from) || !nodes.contains_key(&edge.to))
    {
        return Err("SQL fact endpoints do not match selected paths".into());
    }

    let mut edges: Vec<_> = edges.into_values().collect();
    disambiguate_edges(&mut edges)?;
    let mut claims = nodes
        .values()
        .filter(|node| node.kind == "invariant")
        .map(derive_claim)
        .collect::<Result<Vec<_>, _>>()?;
    disambiguate_claim_rows(&mut claims)?;
    Ok(json!({
        "graph": { "nodes": nodes.into_values().collect::<Vec<_>>(), "edges": edges },
        "evidence": evidence.into_values().collect::<Vec<_>>(),
        "claims": claims
    }))
}

pub(crate) fn merge_disjoint_markdown_rows(
    markdown: &mut Value,
    migrations: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    for pointer in ["/graph/nodes", "/graph/edges", "/evidence", "/claims"] {
        let documents = markdown
            .pointer_mut(pointer)
            .and_then(Value::as_array_mut)
            .ok_or("missing Markdown relation rows")?;
        let migration_rows = migrations
            .pointer(pointer)
            .and_then(Value::as_array)
            .ok_or("missing migration rows")?;
        if pointer == "/graph/edges" {
            let mut combined: Vec<_> = documents
                .drain(..)
                .chain(migration_rows.iter().cloned())
                .collect();
            disambiguate_edge_rows(&mut combined)?;
            *documents = combined;
            continue;
        }
        if pointer == "/claims" {
            let mut combined: Vec<_> = documents
                .drain(..)
                .chain(migration_rows.iter().cloned())
                .collect();
            disambiguate_claim_rows(&mut combined)?;
            *documents = combined;
            continue;
        }
        let mut combined = BTreeMap::<String, Value>::new();
        for row in documents.drain(..).chain(migration_rows.iter().cloned()) {
            let id = row["id"]
                .as_str()
                .ok_or("missing facts identity")?
                .to_owned();
            if let Some(previous) = combined.get(&id) {
                if row["kind"] == "repository" && previous == &row {
                    continue;
                }
                return Err(
                    "SQL and Markdown facts share an identity outside the repository node".into(),
                );
            }
            combined.insert(id, row);
        }
        let mut sorted: Vec<_> = combined.into_iter().collect();
        sorted.sort_by(|left, right| crate::sidecar::compare_text(&left.0, &right.0));
        *documents = sorted.into_iter().map(|(_, row)| row).collect();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn migration_analysis(entries: &[(&str, &str)]) -> SqlAnalysis {
        let mut paths = Vec::new();
        let mut facts = Vec::new();
        let mut ordinal = 1;
        for (path, inv_name) in entries {
            paths.push((*path).to_owned());
            let source = SourceLine {
                file_path: (*path).to_owned(),
                start_line: 1,
                source_kind: "code".into(),
            };
            let mig_id = format!("mig:{path}");
            let inv_id = format!("inv:{inv_name}");
            facts.push(Fact::Node {
                ordinal,
                node: Node {
                    id: mig_id.clone(),
                    kind: "migration".into(),
                    name: (*path).to_owned(),
                    file_path: Some((*path).to_owned()),
                    evidence: vec![source.clone()],
                    metadata: Map::from_iter([("tables".into(), json!("orders"))]),
                    tags: Vec::new(),
                },
            });
            ordinal += 1;
            facts.push(Fact::Edge {
                ordinal,
                kind: "belongs_to".into(),
                from: mig_id.clone(),
                to: "repo:fixture".into(),
                evidence: vec![source.clone()],
                metadata: BTreeMap::new(),
            });
            ordinal += 1;
            facts.push(Fact::Node {
                ordinal,
                node: Node {
                    id: inv_id.clone(),
                    kind: "invariant".into(),
                    name: (*inv_name).to_owned(),
                    file_path: None,
                    evidence: vec![source.clone()],
                    metadata: Map::from_iter([("statement".into(), json!("Must balance."))]),
                    tags: vec!["from-migration".into()],
                },
            });
            ordinal += 1;
            facts.push(Fact::Edge {
                ordinal,
                kind: "related_to".into(),
                from: mig_id,
                to: inv_id,
                evidence: vec![source],
                metadata: BTreeMap::new(),
            });
            ordinal += 1;
        }
        SqlAnalysis { paths, facts }
    }

    #[test]
    fn disambiguates_colliding_sql_edges_and_claims_deterministically() {
        let a = ("migrations/m1a0yhwn.sql", "iba3n8r");
        let b = ("migrations/mhb090w.sql", "i19v6t7k");
        let c = ("migrations/other.sql", "other");

        let single_a = assemble("/fixture", migration_analysis(&[a])).unwrap();
        let single_b = assemble("/fixture", migration_analysis(&[b])).unwrap();
        let belongs_id = |snapshot: &Value| {
            snapshot["graph"]["edges"]
                .as_array()
                .unwrap()
                .iter()
                .find(|edge| edge["kind"] == "belongs_to")
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let short_edge = belongs_id(&single_a);
        assert_eq!(short_edge, belongs_id(&single_b));
        let short_claim = single_a["claims"][0]["id"].as_str().unwrap().to_owned();
        assert_eq!(short_claim, single_b["claims"][0]["id"].as_str().unwrap());

        let forward = assemble("/fixture", migration_analysis(&[a, b, c])).unwrap();
        let reverse = assemble("/fixture", migration_analysis(&[c, b, a])).unwrap();
        assert_eq!(forward, reverse);

        let belongs: Vec<_> = forward["graph"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|edge| edge["kind"] == "belongs_to")
            .collect();
        assert_eq!(belongs.len(), 3);
        for edge in belongs
            .iter()
            .filter(|edge| edge["from"] != "mig:migrations/other.sql")
        {
            let digest = semctx_canonical::digest_canonical(&json!([
                "edge-v1",
                edge["kind"],
                edge["from"],
                edge["to"]
            ]))
            .unwrap();
            assert_eq!(edge["id"], format!("{short_edge}:{digest}"));
        }

        let claims = forward["claims"].as_array().unwrap();
        assert_eq!(claims.len(), 3);
        for claim in claims
            .iter()
            .filter(|claim| claim["subjectNodeIds"] != json!(["inv:other"]))
        {
            let digest = semctx_canonical::digest_canonical(&json!([
                "claim-v1",
                claim["kind"],
                claim["subjectNodeIds"],
                claim["statement"]
            ]))
            .unwrap();
            assert_eq!(claim["id"], format!("{short_claim}:{digest}"));
        }
    }
}
