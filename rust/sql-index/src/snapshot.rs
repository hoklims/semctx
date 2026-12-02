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

fn derive_claim(node: &Node) -> Result<(String, Value), String> {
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
    let claim = json!({
        "id": id, "kind": "invariant", "statement": statement, "subjectNodeIds": [node.id],
        "evidenceIds": evidence_ids, "authority": authority, "freshness": freshness,
        "confidence": confidence, "verificationStatus": "inferred", "tags": ["invariant", "from-migration"]
    });
    Ok((id, claim))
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
    let mut edges = BTreeMap::<String, Edge>::new();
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
                let hash = fnv1a(&format!("{from}->{to}"));
                let id = format!("edge:{kind}:{hash:08x}");
                if let Some(existing) = edges.get_mut(&id) {
                    if existing.from != from || existing.to != to {
                        return Err("SQL edge identity collision".into());
                    }
                    existing.evidence.extend(evidence);
                } else {
                    edges.insert(
                        id.clone(),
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

    let claims = nodes
        .values()
        .filter(|node| node.kind == "invariant")
        .map(derive_claim)
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    Ok(json!({
        "graph": { "nodes": nodes.into_values().collect::<Vec<_>>(), "edges": edges.into_values().collect::<Vec<_>>() },
        "evidence": evidence.into_values().collect::<Vec<_>>(),
        "claims": claims.into_values().collect::<Vec<_>>()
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
