use crate::{document_facts, facts::slugify};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "code",
    rename_all = "SCREAMING_SNAKE_CASE",
    rename_all_fields = "camelCase"
)]
pub enum DocumentProjectionError {
    InvalidDocumentScope,
    FactIdConflict {
        id: String,
        existing_kind: String,
        incoming_kind: String,
    },
}

impl std::fmt::Display for DocumentProjectionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDocumentScope => {
                formatter.write_str("unsupported Markdown document scope")
            }
            Self::FactIdConflict {
                id,
                existing_kind,
                incoming_kind,
            } => write!(
                formatter,
                "PlaneAAssemblyError: FACT_ID_CONFLICT: {}",
                json!({"id":id,"existingKind":existing_kind,"incomingKind":incoming_kind}),
            ),
        }
    }
}

impl std::error::Error for DocumentProjectionError {}

fn compare_text(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn short_hash(text: &str) -> String {
    let hash = text.encode_utf16().fold(0x811c9dc5u32, |hash, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(0x01000193)
    });
    format!("{hash:08x}")
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().expect("required producer field")
}

fn evidence(value: &Value) -> impl Iterator<Item = &Value> {
    value["evidence"]
        .as_array()
        .expect("producer evidence")
        .iter()
}

fn merge_evidence(existing: &mut Value, incoming: &Value) {
    existing["evidence"]
        .as_array_mut()
        .expect("producer evidence")
        .extend(evidence(incoming).cloned());
}

fn insert_node(
    nodes: &mut BTreeMap<String, Value>,
    fact: Value,
) -> Result<(), DocumentProjectionError> {
    use std::collections::btree_map::Entry;

    let id = field(&fact, "id").to_owned();
    match nodes.entry(id.clone()) {
        Entry::Vacant(entry) => {
            entry.insert(fact);
        }
        Entry::Occupied(mut entry) => {
            let existing = entry.get_mut();
            if ["kind", "name", "filePath", "boundedContext"]
                .iter()
                .any(|key| existing[*key] != fact[*key])
            {
                return Err(DocumentProjectionError::FactIdConflict {
                    id,
                    existing_kind: field(existing, "kind").to_owned(),
                    incoming_kind: field(&fact, "kind").to_owned(),
                });
            }
            merge_evidence(existing, &fact);
        }
    }
    Ok(())
}

fn evidence_id(reference: &Value) -> String {
    format!("ev:document:{}:1:0", field(reference, "filePath"))
}

fn claim<'a>(
    kind: &str,
    statement: String,
    subjects: &[&str],
    sources: impl Iterator<Item = &'a Value>,
    status: &str,
    tags: &[&str],
) -> Value {
    let mut subject_set = BTreeSet::new();
    let subject_node_ids: Vec<_> = subjects
        .iter()
        .copied()
        .filter(|id| subject_set.insert(*id))
        .collect();
    let mut evidence_set = BTreeSet::new();
    let evidence_ids: Vec<_> = sources
        .map(evidence_id)
        .filter(|id| evidence_set.insert(id.clone()))
        .collect();
    let (authority, freshness) = match status {
        "documented" => (0.6, 0.7),
        "inferred" => (0.4, 0.6),
        "contradicted" => (0.15, 0.1),
        "deprecated" => (0.1, 0.05),
        _ => unreachable!("unsupported document claim status"),
    };
    let source_kinds = if evidence_ids.is_empty() { 0.0 } else { 1.0 };
    let confidence = context_scoring::compute_confidence(authority, freshness, source_kinds)
        .expect("finite document claim scores");
    let slug = slugify(&statement);
    let prefix = &slug[..slug.len().min(40)];
    let identity = short_hash(&format!("{}::{statement}", subjects.join("|")));
    json!({
        "id": format!("claim:{kind}:{prefix}-{identity}"), "kind":kind,
        "statement":statement, "subjectNodeIds":subject_node_ids, "evidenceIds":evidence_ids,
        "authority":authority, "freshness":freshness, "confidence":confidence,
        "verificationStatus":status, "tags":tags
    })
}

fn claims(nodes: &BTreeMap<String, Value>, edges: &[Value]) -> Vec<Value> {
    let mut claims = Vec::new();
    for (id, node) in nodes {
        let name = field(node, "name");
        let (kind, statement, status, tags): (_, _, _, &[_]) = match field(node, "kind") {
            "invariant" => (
                "invariant",
                format!("Invariant: {name}"),
                "documented",
                &["invariant", "from-doc"],
            ),
            "capability" => (
                "capability",
                format!("Capability \"{name}\" is implemented by 0 symbol(s)."),
                "inferred",
                &["capability"],
            ),
            "decision" => (
                "decision",
                field(&node["metadata"], "statement").to_owned(),
                "documented",
                &["decision"],
            ),
            "document" if node["metadata"]["deprecated"] == true => (
                "deprecation",
                format!(
                    "Deprecated documentation \"{name}\" — its assertions are no longer authoritative."
                ),
                "deprecated",
                &["deprecation", "documentation"],
            ),
            _ => continue,
        };
        claims.push(claim(kind, statement, &[id], evidence(node), status, tags));
    }
    for edge in edges.iter().filter(|edge| edge["kind"] == "contradicts") {
        let from = field(edge, "from");
        let to = field(edge, "to");
        let source = &nodes[from];
        let target = &nodes[to];
        let statement = format!(
            "Documentation \"{}\" contradicts \"{}\".",
            field(source, "name"),
            field(target, "name")
        );
        claims.push(claim(
            "assumption",
            statement,
            &[from, to],
            evidence(source).chain(evidence(edge)),
            "contradicted",
            &["contradiction", "documentation"],
        ));
    }
    claims.sort_by(|left, right| compare_text(field(left, "id"), field(right, "id")));
    let mut renamed = false;
    for group in claims.chunk_by_mut(|left, right| left["id"] == right["id"]) {
        if group.len() < 2 {
            continue;
        }
        for item in group {
            let key = json!([
                "claim-v1",
                item["kind"],
                item["subjectNodeIds"],
                item["statement"]
            ]);
            let digest =
                semctx_canonical::digest_canonical(&key).expect("canonical document claim key");
            let id = field(item, "id").to_owned();
            item["id"] = json!(format!("{id}:{digest}"));
        }
        renamed = true;
    }
    if renamed {
        claims.sort_by(|left, right| compare_text(field(left, "id"), field(right, "id")));
    }
    claims
}

pub fn project_documents(
    repository_root: &str,
    documents: &[(&str, &str)],
) -> Result<Value, DocumentProjectionError> {
    let name = repository_root
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .ok_or(DocumentProjectionError::InvalidDocumentScope)?;
    let repository_id = format!("repo:{}", slugify(name));
    let mut documents = documents.to_vec();
    documents.sort_by(|left, right| compare_text(left.0, right.0));
    if documents.windows(2).any(|pair| pair[0].0 == pair[1].0)
        || documents.iter().any(|(path, _)| {
            !(path.ends_with(".md") || path.ends_with(".mdx"))
                || path.contains('\\')
                || path
                    .split('/')
                    .any(|segment| matches!(segment, "" | "." | ".."))
        })
    {
        return Err(DocumentProjectionError::InvalidDocumentScope);
    }
    let mut nodes = BTreeMap::from([(
        repository_id.clone(),
        json!({
            "id":repository_id, "kind":"repository", "name":name,
            "evidence":[], "tags":[], "metadata":{"root":repository_root}
        }),
    )]);
    let mut edges_by_tuple = BTreeMap::<(String, String, String), Value>::new();
    let mut records = BTreeMap::new();
    for (path, content) in documents {
        for mut fact in document_facts(path, content, &repository_id, 0) {
            for source in evidence(&fact) {
                let id = evidence_id(source);
                records.entry(id.clone()).or_insert_with(|| {
                    let mut record = source.clone();
                    record["id"] = json!(id);
                    record
                });
            }
            let fact_type = fact
                .as_object_mut()
                .expect("producer fact")
                .remove("factType");
            fact.as_object_mut()
                .expect("producer fact")
                .remove("ordinal");
            if fact_type.as_ref().and_then(Value::as_str) == Some("node") {
                insert_node(&mut nodes, fact)?;
            } else {
                let tuple = (
                    field(&fact, "kind").to_owned(),
                    field(&fact, "from").to_owned(),
                    field(&fact, "to").to_owned(),
                );
                fact.as_object_mut()
                    .expect("producer fact")
                    .remove("provenance");
                if let Some(existing) = edges_by_tuple.get_mut(&tuple) {
                    merge_evidence(existing, &fact);
                } else {
                    edges_by_tuple.insert(tuple, fact);
                }
            }
        }
    }
    let mut short_id_counts = BTreeMap::<String, usize>::new();
    for (kind, from, to) in edges_by_tuple.keys() {
        let short_id = format!("edge:{kind}:{}", short_hash(&format!("{from}->{to}")));
        *short_id_counts.entry(short_id).or_default() += 1;
    }
    let mut unresolved = Vec::new();
    let mut edges = Vec::new();
    for ((kind, from, to), mut edge) in edges_by_tuple {
        let short_id = format!("edge:{kind}:{}", short_hash(&format!("{from}->{to}")));
        let id = if short_id_counts.get(&short_id).copied().unwrap_or_default() > 1 {
            let digest = semctx_canonical::digest_canonical(&json!(["edge-v1", kind, from, to]))
                .expect("canonical edge key");
            format!("{short_id}:{digest}")
        } else {
            short_id
        };
        edge["id"] = json!(id);
        if nodes.contains_key(&to) {
            edges.push(edge);
        } else {
            unresolved.push(json!({
                "edgeId":id, "kind":edge["kind"], "from":edge["from"], "to":to, "missing":to
            }));
        }
    }
    edges.sort_by(|left, right| compare_text(field(left, "id"), field(right, "id")));
    unresolved.sort_by(|left, right| compare_text(field(left, "edgeId"), field(right, "edgeId")));
    let claims = claims(&nodes, &edges);
    let sorted = |items: BTreeMap<String, Value>| {
        let mut items: Vec<_> = items.into_iter().collect();
        items.sort_by(|left, right| compare_text(&left.0, &right.0));
        items
            .into_iter()
            .map(|(_, value)| value)
            .collect::<Vec<_>>()
    };
    Ok(json!({
        "graph":{"nodes":sorted(nodes),"edges":edges}, "evidence":sorted(records),
        "claims":claims, "unresolvedReferences":unresolved,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_markup_links_resolved_contradictions_and_unresolved_fragments() {
        let projection = project_documents(
            "/fixture",
            &[
                ("docs/target.md", "# Prior policy\n\n## Balance\n"),
                (
                    "docs/source.mdx",
                    "---\ntype: adr\nstatus: deprecated\ncapabilities: [Payment Flow, Checkout]\ninvariants: [Every payment balances]\nboundedContext: Payments\ndecision: Keep the ledger authorized\ncontradicts: [docs/target.md, docs/target.md#balance, docs/missing.mdx#missing]\n---\n# Source decision\n<Badge />\n",
                ),
                (
                    "docs/plain.md",
                    "# Plain links\n\n[Prior policy](target.md) [balance](target.md#balance) [missing](missing.mdx).\n",
                ),
            ],
        )
        .unwrap();
        let edges = projection["graph"]["edges"].as_array().unwrap();
        let outgoing_from_plain_note: Vec<_> = edges
            .iter()
            .filter(|edge| edge["from"] == "doc:docs/plain.md")
            .map(|edge| &edge["kind"])
            .collect();
        assert_eq!(outgoing_from_plain_note, [&json!("belongs_to")]);
        let contradictions: Vec<_> = edges
            .iter()
            .filter(|edge| edge["kind"] == "contradicts")
            .map(|edge| &edge["to"])
            .collect();
        assert_eq!(contradictions, [&json!("doc:docs/target.md")]);
        assert_eq!(
            projection["unresolvedReferences"],
            json!([
                {"edgeId":"edge:contradicts:c6d4c427", "kind":"contradicts",
                    "from":"doc:docs/source.mdx","to":"doc:docs/target.md#balance",
                    "missing":"doc:docs/target.md#balance"},
                {"edgeId":"edge:contradicts:d8c42fde", "kind":"contradicts",
                    "from":"doc:docs/source.mdx","to":"doc:docs/missing.mdx#missing",
                    "missing":"doc:docs/missing.mdx#missing"}
            ])
        );
        let claims: Vec<_> = projection["claims"]
            .as_array()
            .unwrap()
            .iter()
            .map(|claim| (field(claim, "kind"), field(claim, "verificationStatus")))
            .collect();
        assert_eq!(
            claims,
            [
                ("assumption", "contradicted"),
                ("capability", "inferred"),
                ("capability", "inferred"),
                ("decision", "documented"),
                ("deprecation", "deprecated"),
                ("invariant", "documented"),
            ]
        );
    }

    #[test]
    fn merges_repeated_facts_but_rejects_an_incompatible_name_at_the_same_id() {
        let original = "---\ncapabilities: [Payment Flow, Payment Flow]\n---\n# Original\n";
        let compatible = "---\ncapabilities: [Payment Flow]\n---\n# Duplicate\n";
        let incompatible = "---\ncapabilities: [Payment flow]\n---\n# Collision\n";
        let projection = project_documents(
            "/fixture",
            &[("docs/b.md", compatible), ("docs/a.md", original)],
        )
        .unwrap();
        let capability = projection["graph"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == "cap:payment-flow")
            .unwrap();
        assert_eq!(
            evidence(capability)
                .map(|source| field(source, "filePath"))
                .collect::<Vec<_>>(),
            ["docs/a.md", "docs/a.md", "docs/b.md"]
        );
        assert_eq!(
            project_documents(
                "/fixture",
                &[("docs/a.md", original), ("docs/b.md", incompatible)]
            ),
            Err(DocumentProjectionError::FactIdConflict {
                id: "cap:payment-flow".to_owned(),
                existing_kind: "capability".to_owned(),
                incoming_kind: "capability".to_owned(),
            })
        );
    }

    #[test]
    fn rejects_paths_outside_the_retained_document_scope() {
        for documents in [
            vec![("../escape.md", "")],
            vec![("schema.sql", "")],
            vec![("docs/a.md", ""), ("docs/a.md", "")],
        ] {
            assert_eq!(
                project_documents("/fixture", &documents),
                Err(DocumentProjectionError::InvalidDocumentScope)
            );
        }
    }

    #[test]
    fn disambiguates_colliding_edge_and_claim_ids_deterministically() {
        let body = "---\nstatus: deprecated\n---\n# Note\n";
        let doc_a = ("docs/d9s2zwx.md", body);
        let doc_b = ("docs/d1rffe85.md", body);
        let doc_c = ("docs/other.md", body);

        let single_a = project_documents("/fixture", &[doc_a]).unwrap();
        let single_b = project_documents("/fixture", &[doc_b]).unwrap();
        assert_eq!(
            single_a["graph"]["edges"][0]["id"],
            single_b["graph"]["edges"][0]["id"]
        );
        assert_eq!(single_a["claims"][0]["id"], single_b["claims"][0]["id"]);
        let short_edge = single_a["graph"]["edges"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let short_claim = single_a["claims"][0]["id"].as_str().unwrap().to_owned();

        let forward = project_documents("/fixture", &[doc_a, doc_b, doc_c]).unwrap();
        let reverse = project_documents("/fixture", &[doc_c, doc_b, doc_a]).unwrap();
        assert_eq!(forward, reverse);

        let edges = forward["graph"]["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 3);
        let colliding_edges: Vec<_> = edges
            .iter()
            .filter(|edge| edge["from"] != "doc:docs/other.md")
            .collect();
        assert_eq!(colliding_edges.len(), 2);
        for edge in &colliding_edges {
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
        let colliding_claims: Vec<_> = claims
            .iter()
            .filter(|claim| claim["subjectNodeIds"] != json!(["doc:docs/other.md"]))
            .collect();
        assert_eq!(colliding_claims.len(), 2);
        for item in &colliding_claims {
            let digest = semctx_canonical::digest_canonical(&json!([
                "claim-v1",
                item["kind"],
                item["subjectNodeIds"],
                item["statement"]
            ]))
            .unwrap();
            assert_eq!(item["id"], format!("{short_claim}:{digest}"));
        }
    }
}
