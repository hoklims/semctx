use context_scoring::compute_confidence;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::UnicodeNormalization;

#[derive(Deserialize)]
struct Graph {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    kind: String,
    name: String,
    tags: Vec<String>,
    metadata: Map<String, Value>,
    evidence: Vec<Value>,
    exported: Option<bool>,
}

#[derive(Deserialize)]
struct Edge {
    id: String,
    kind: String,
    from: String,
    to: String,
    evidence: Vec<Value>,
}

struct Index<'a> {
    graph: &'a Graph,
    nodes: BTreeMap<&'a str, &'a Node>,
    incoming: BTreeMap<&'a str, Vec<&'a Edge>>,
    outgoing: BTreeMap<&'a str, Vec<&'a Edge>>,
}

impl<'a> Index<'a> {
    fn new(graph: &'a Graph) -> Result<Self, String> {
        let mut index = Self {
            graph,
            nodes: BTreeMap::new(),
            incoming: BTreeMap::new(),
            outgoing: BTreeMap::new(),
        };
        for node in &graph.nodes {
            if node.id.is_empty() || node.kind.is_empty() {
                return Err("invalid graph node identity".into());
            }
            for reference in &node.evidence {
                evidence_id(reference)?;
            }
            index.nodes.insert(&node.id, node);
        }
        for edge in &graph.edges {
            if edge.id.is_empty()
                || edge.from.is_empty()
                || edge.to.is_empty()
                || edge.kind.is_empty()
            {
                return Err("invalid graph edge identity".into());
            }
            for reference in &edge.evidence {
                evidence_id(reference)?;
            }
            index.incoming.entry(&edge.to).or_default().push(edge);
            index.outgoing.entry(&edge.from).or_default().push(edge);
        }
        Ok(index)
    }

    fn nodes_of_kind<'b>(&'b self, kind: &'b str) -> impl Iterator<Item = &'b Node> {
        self.graph
            .nodes
            .iter()
            .filter(move |node| node.kind == kind)
    }

    fn incoming_sources(&self, id: &str, kind: &str) -> Vec<String> {
        self.incoming
            .get(id)
            .into_iter()
            .flatten()
            .filter(|edge| edge.kind == kind)
            .map(|edge| edge.from.clone())
            .collect()
    }

    fn outgoing_targets(&self, id: &str, kind: &str) -> Vec<String> {
        self.outgoing
            .get(id)
            .into_iter()
            .flatten()
            .filter(|edge| edge.kind == kind)
            .map(|edge| edge.to.clone())
            .collect()
    }

    fn is_tested(&self, id: &str) -> bool {
        self.outgoing
            .get(id)
            .into_iter()
            .flatten()
            .any(|edge| edge.kind == "tested_by")
    }

    fn evidence(&self, subjects: &[String]) -> Vec<&Value> {
        subjects
            .iter()
            .filter_map(|id| self.nodes.get(id.as_str()))
            .flat_map(|node| &node.evidence)
            .collect()
    }
}

fn evidence_id(reference: &Value) -> Result<String, String> {
    let source = reference["sourceKind"]
        .as_str()
        .filter(|source| {
            matches!(
                *source,
                "code" | "test" | "document" | "git" | "runtime" | "manual"
            )
        })
        .ok_or("invalid evidence sourceKind")?;
    let path = reference["filePath"]
        .as_str()
        .ok_or("invalid evidence filePath")?
        .replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    let line = |key| match reference.get(key) {
        None => Ok(0),
        Some(value) => value
            .as_u64()
            .filter(|line| *line > 0 && *line <= 9_007_199_254_740_991)
            .ok_or_else(|| format!("invalid evidence {key}")),
    };
    Ok(format!(
        "ev:{source}:{path}:{}:{}",
        line("startLine")?,
        line("endLine")?
    ))
}

fn slug(statement: &str) -> String {
    let ascii: String = statement
        .to_lowercase()
        .nfkd()
        .filter(char::is_ascii)
        .collect();
    let slug = ascii
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "empty".into()
    } else {
        slug.chars().take(40).collect()
    }
}

fn unique<T: Ord + Clone>(values: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut seen = BTreeSet::new();
    values
        .into_iter()
        .filter(|value| seen.insert(value.clone()))
        .collect()
}

fn make_claim(
    kind: &str,
    statement: String,
    subjects: Vec<String>,
    evidence: Vec<&Value>,
    status: &str,
    tags: Vec<String>,
) -> Result<Value, String> {
    let (authority, freshness) = match status {
        "statically_verified" => (0.95, 0.9),
        "tested" => (0.85, 0.85),
        "documented" => (0.6, 0.7),
        "inferred" => (0.4, 0.6),
        "contradicted" => (0.15, 0.1),
        "deprecated" => (0.1, 0.05),
        _ => return Err("unsupported claim status".into()),
    };
    let hash = format!("{}::{statement}", subjects.join("|"))
        .encode_utf16()
        .fold(0x811c9dc5u32, |hash, unit| {
            (hash ^ u32::from(unit)).wrapping_mul(0x01000193)
        });
    let sources = evidence
        .iter()
        .filter_map(|reference| reference["sourceKind"].as_str())
        .collect::<BTreeSet<_>>();
    let evidence_ids = evidence
        .into_iter()
        .map(evidence_id)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({
        "id": format!("claim:{kind}:{}-{hash:08x}", slug(&statement)),
        "kind": kind, "statement": statement, "subjectNodeIds": unique(subjects),
        "evidenceIds": unique(evidence_ids), "authority": authority, "freshness": freshness,
        "confidence": compute_confidence(authority, freshness, sources.len() as f64)?,
        "verificationStatus": status, "tags": tags,
    }))
}

fn tags(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn has_tag(node: &Node, tag: &str) -> bool {
    node.tags.iter().any(|value| value == tag)
}

fn statement(node: &Node, fallback: String) -> String {
    node.metadata
        .get("statement")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or(fallback)
}

fn relation_claim(index: &Index<'_>, node: &Node) -> Result<Option<Value>, String> {
    let (relation, status, value, claim_tags) = match node.kind.as_str() {
        "invariant" => (
            "constrained_by",
            "inferred",
            statement(node, format!("Invariant: {}", node.name)),
            std::iter::once("invariant".into())
                .chain(node.tags.clone())
                .collect(),
        ),
        "capability" => {
            let count = index
                .incoming_sources(&node.id, "implements_capability")
                .len();
            if count == 0 && !has_tag(node, "from-doc") {
                return Ok(None);
            }
            (
                "implements_capability",
                "inferred",
                format!(
                    "Capability \"{}\" is implemented by {count} symbol(s).",
                    node.name
                ),
                tags(&["capability"]),
            )
        }
        "contract" => (
            "declares",
            "statically_verified",
            statement(node, format!("Contract: {}", node.name)),
            tags(&["contract"]),
        ),
        "risk" => (
            "related_to",
            "inferred",
            statement(node, format!("Risk: {}", node.name)),
            tags(&["risk"]),
        ),
        _ => return Ok(None),
    };
    let related = index.incoming_sources(&node.id, relation);
    let status = if node.kind == "risk" {
        status
    } else if has_tag(node, "statement-divergent") {
        "contradicted"
    } else if matches!(node.kind.as_str(), "invariant" | "capability")
        && related.iter().any(|id| index.is_tested(id))
    {
        "tested"
    } else if (node.kind == "invariant" && has_tag(node, "from-doc"))
        || (node.kind == "capability" && has_tag(node, "from-code"))
    {
        "documented"
    } else {
        status
    };
    let subjects = std::iter::once(node.id.clone())
        .chain(related)
        .collect::<Vec<_>>();
    make_claim(
        &node.kind,
        value,
        subjects.clone(),
        index.evidence(&subjects),
        status,
        claim_tags,
    )
    .map(Some)
}

fn direct_claim(index: &Index<'_>, node: &Node) -> Result<Option<Value>, String> {
    let is_rust = node
        .metadata
        .get("language")
        .and_then(Value::as_str)
        == Some("rust");
    match node.kind.as_str() {
        "interface" | "type" if node.exported == Some(true) && !is_rust => make_claim(
            "contract",
            format!(
                "Exported {} \"{}\" is a public, compiler-enforced contract.",
                node.kind, node.name
            ),
            vec![node.id.clone()],
            node.evidence.iter().collect(),
            "statically_verified",
            tags(&["contract", "exported"]),
        )
        .map(Some),
        "decision" => make_claim(
            "decision",
            statement(node, node.name.clone()),
            vec![node.id.clone()],
            node.evidence.iter().collect(),
            "documented",
            tags(&["decision"]),
        )
        .map(Some),
        "test" => {
            let covered = index.outgoing_targets(&node.id, "covers");
            if covered.is_empty() {
                return Ok(None);
            }
            let subjects = std::iter::once(node.id.clone())
                .chain(covered)
                .collect::<Vec<_>>();
            make_claim(
                "behavior",
                format!("Behaviour covered by test {}.", node.name),
                subjects.clone(),
                index.evidence(&subjects),
                "tested",
                tags(&["behavior"]),
            )
            .map(Some)
        }
        _ => Ok(None),
    }
}

fn documentation_claims(index: &Index<'_>, node: &Node) -> Result<Vec<Value>, String> {
    let mut claims = Vec::new();
    if node.metadata.get("deprecated") == Some(&Value::Bool(true)) || has_tag(node, "deprecated") {
        claims.push(make_claim(
            "deprecation",
            format!(
                "Deprecated documentation \"{}\" — its assertions are no longer authoritative.",
                node.name
            ),
            vec![node.id.clone()],
            node.evidence.iter().collect(),
            "deprecated",
            tags(&["deprecation", "documentation"]),
        )?);
    }
    for edge in index
        .outgoing
        .get(node.id.as_str())
        .into_iter()
        .flatten()
        .filter(|edge| edge.kind == "contradicts")
    {
        let target_name = index
            .nodes
            .get(edge.to.as_str())
            .map_or(edge.to.as_str(), |target| target.name.as_str());
        claims.push(make_claim(
            "assumption",
            format!(
                "Documentation \"{}\" contradicts \"{target_name}\".",
                node.name
            ),
            vec![node.id.clone(), edge.to.clone()],
            node.evidence.iter().chain(&edge.evidence).collect(),
            "contradicted",
            tags(&["contradiction", "documentation"]),
        )?);
    }
    Ok(claims)
}

#[cfg(test)]
#[test]
fn colliding_contracts_preserve_distinct_subjects_and_reject_duplicate_claims() -> Result<(), String>
{
    let node = |path: &str| {
        json!({
            "id":format!("sym:interface:{path}:Shared"),"kind":"interface","name":"Shared","exported":true,
            "evidence":[{"filePath":path,"sourceKind":"code"}],"tags":[],"metadata":{}
        })
    };
    let claims = |nodes: &[&Value]| projected_claims(&json!({"nodes":nodes,"edges":[]}), true);
    let a = node("src/f1a0jv2k.ts");
    let b = node("src/f1hp5s0z.ts");
    let c = node("src/other.ts");
    let legacy = "claim:contract:exported-interface-shared-is-a-public-co-a4c95190";
    assert_eq!(claims(&[&a])?[0]["id"], legacy);
    assert_eq!(claims(&[&b])?[0]["id"], legacy);
    let original = build_claims(&json!({"nodes":[a,b],"edges":[]}))?;
    assert_eq!(original, claims(&[&a, &b])?);
    assert_eq!(original.len(), 2);
    assert!(original.iter().all(|row| row["id"] != legacy));
    let rows = claims(&[&a, &b, &c])?;
    assert_eq!(rows, claims(&[&c, &b, &a])?);
    assert_eq!(rows.len(), 3);
    assert!(rows.contains(&claims(&[&c])?[0]));
    let ids = rows
        .iter()
        .map(|r| crate::text(r, "id"))
        .collect::<Result<BTreeSet<_>, _>>()?;
    assert_eq!(ids.len(), 3);
    assert!(!ids.contains(legacy));
    assert!(claims(&[&a, &a, &b]).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn rust_exported_types_do_not_synthesize_contract_claims() -> Result<(), String> {
    let graph = json!({
        "nodes": [
            {
                "id": "sym:type:src/lib.rs:Account",
                "kind": "type",
                "name": "Account",
                "exported": true,
                "evidence": [{"filePath": "src/lib.rs", "sourceKind": "code", "startLine": 1, "endLine": 3}],
                "tags": [],
                "metadata": {"language": "rust", "rustKind": "struct_item", "visibility": "pub"}
            },
            {
                "id": "sym:type:src/lib.rs:Service",
                "kind": "type",
                "name": "Service",
                "exported": true,
                "evidence": [{"filePath": "src/lib.rs", "sourceKind": "code", "startLine": 4, "endLine": 6}],
                "tags": [],
                "metadata": {"language": "rust", "rustKind": "trait_item", "visibility": "pub"}
            },
            {
                "id": "contract:explicit",
                "kind": "contract",
                "name": "explicit",
                "exported": false,
                "evidence": [{"filePath": "src/lib.rs", "sourceKind": "code", "startLine": 7, "endLine": 7}],
                "tags": ["from-code"],
                "metadata": {"language": "rust", "statement": "Explicit contract"}
            },
            {
                "id": "sym:type:src/types.ts:AccountDto",
                "kind": "type",
                "name": "AccountDto",
                "exported": true,
                "evidence": [{"filePath": "src/types.ts", "sourceKind": "code", "startLine": 1, "endLine": 1}],
                "tags": [],
                "metadata": {"language": "typescript"}
            }
        ],
        "edges": []
    });
    let rows = build_claims(&graph)?;
    assert!(
        !rows.iter().any(|claim| {
            claim["kind"] == "contract"
                && claim["subjectNodeIds"] == json!(["sym:type:src/lib.rs:Account"])
        }),
        "{rows:?}"
    );
    assert!(
        !rows.iter().any(|claim| {
            claim["kind"] == "contract"
                && claim["subjectNodeIds"] == json!(["sym:type:src/lib.rs:Service"])
        }),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|claim| {
            claim["kind"] == "contract"
                && claim["subjectNodeIds"] == json!(["contract:explicit"])
        }),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|claim| {
            claim["kind"] == "contract"
                && claim["subjectNodeIds"] == json!(["sym:type:src/types.ts:AccountDto"])
        }),
        "{rows:?}"
    );
    Ok(())
}

pub fn build_claims(graph: &Value) -> Result<Vec<Value>, String> {
    projected_claims(graph, false)
}

pub(crate) fn projected_claims(graph: &Value, bound_sources: bool) -> Result<Vec<Value>, String> {
    let graph =
        Graph::deserialize(graph).map_err(|error| format!("invalid claim graph: {error}"))?;
    let index = Index::new(&graph)?;
    let mut claims = Vec::new();
    for kind in [
        "invariant",
        "capability",
        "contract",
        "interface",
        "type",
        "test",
        "decision",
        "risk",
    ] {
        for node in index.nodes_of_kind(kind) {
            if let Some(claim) = relation_claim(&index, node)?.or(direct_claim(&index, node)?) {
                claims.push(claim);
            }
        }
    }
    for node in index.nodes_of_kind("document") {
        claims.extend(documentation_claims(&index, node)?);
    }
    let order = |left: &Value, right: &Value| {
        left["id"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(right["id"].as_str().unwrap_or_default().encode_utf16())
    };
    claims.sort_by(order);
    let _ = bound_sources;
    // SQLite stores one row per claim ID. Keep the historical short ID
    // for singletons and bind every colliding claim to its own subjects.
    let mut renamed = false;
    for group in claims.chunk_by_mut(|left, right| left["id"] == right["id"]) {
        if group.len() < 2 {
            continue;
        }
        let mut digests = BTreeSet::new();
        for claim in group {
            let key = json!([
                "claim-v1",
                claim["kind"],
                claim["subjectNodeIds"],
                claim["statement"]
            ]);
            let digest = semctx_canonical::digest_canonical(&key)?;
            let id = crate::text(claim, "id")?;
            if !digests.insert(digest.clone()) {
                return Err(format!("duplicate claim {id}"));
            }
            claim["id"] = json!(format!("{id}:{digest}"));
        }
        renamed = true;
    }
    if renamed {
        claims.sort_by(order);
    }
    Ok(claims)
}
