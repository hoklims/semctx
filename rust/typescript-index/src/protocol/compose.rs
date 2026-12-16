//! Join per-file occurrences after the compiler graph and source bindings
//! have been checked. Preserve each occurrence in the ledger.
use super::{Result, text};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Records = BTreeMap<String, Value>;

fn take_rows(rows: &mut Value) -> Result<Records> {
    let mut records = Records::new();
    for row in rows.as_array_mut().ok_or("missing graph rows")?.drain(..) {
        let id = text(&row, "id")?.to_owned();
        if records.insert(id, row).is_some() {
            return Err("duplicate compiler identity".into());
        }
    }
    Ok(records)
}

fn ordered(records: Records) -> Value {
    let mut rows: Vec<_> = records.into_values().collect();
    rows.sort_by(|a, b| {
        a["id"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(b["id"].as_str().unwrap_or_default().encode_utf16())
    });
    Value::Array(rows)
}

fn legacy_edge_id(edge: &Value) -> Result<String> {
    let from = text(edge, "from")?;
    let to = text(edge, "to")?;
    let hash = from
        .encode_utf16()
        .chain("->".encode_utf16())
        .chain(to.encode_utf16())
        .fold(0x811c9dc5u32, |h, c| {
            (h ^ u32::from(c)).wrapping_mul(0x01000193)
        });
    Ok(format!("edge:{}:{hash:08x}", text(edge, "kind")?))
}

fn edge_id(edge: &Value, path: &str) -> Result<String> {
    // Rust structural edges are new. Bind their entire tuple, independent
    // of insertion order, without renumbering historical graph identities.
    if path.ends_with(".rs") {
        let kind = text(edge, "kind")?;
        let from = text(edge, "from")?;
        let to = text(edge, "to")?;
        let digest = semctx_canonical::digest_canonical(&json!(["rust-edge-v1", kind, from, to]))?;
        return Ok(format!("edge:{kind}:{digest}"));
    }
    legacy_edge_id(edge)
}

/// A repeated occurrence of the same relation is not a hash collision.
/// Mark every contested short key before assigning any projected identities,
/// so neither the compiler nor the first encountered file wins the key.
pub(super) struct EdgeIds(BTreeSet<String>);

impl EdgeIds {
    pub(super) fn from_sidecar(sidecar: &Value) -> Result<Self> {
        let mut seen = BTreeMap::new();
        let mut collisions = BTreeSet::new();
        for batch in sidecar["factBatches"]
            .as_array()
            .ok_or("missing fact batches")?
        {
            if batch["scope"]["language"] == "rust" {
                continue; // Structural Rust edges already use the full tuple digest.
            }
            for fact in batch["facts"].as_array().ok_or("missing source facts")? {
                if fact["factType"] != "edge" {
                    continue;
                }
                let id = legacy_edge_id(fact)?;
                let endpoints = (text(fact, "from")?, text(fact, "to")?);
                if seen.get(&id).is_some_and(|first| *first != endpoints) {
                    collisions.insert(id);
                } else {
                    seen.insert(id, endpoints);
                }
            }
        }
        Ok(Self(collisions))
    }

    fn resolve(&self, edge: &Value, id: String) -> Result<String> {
        if !self.0.contains(&id) {
            return Ok(id);
        }
        let key = json!(["edge-v1", edge["kind"], edge["from"], edge["to"]]);
        Ok(format!(
            "{id}:{}",
            semctx_canonical::digest_canonical(&key)?
        ))
    }

    pub(super) fn apply_to_compiler(&self, batch: &mut crate::CapturedBatch) -> Result<()> {
        for fact in &mut batch.facts {
            if let crate::Fact::Edge { payload } = fact {
                let id = legacy_edge_id(payload)?;
                if payload["id"] != id {
                    return Err("compiler edge identity mismatch".into());
                }
                if self.0.contains(&id) {
                    payload["id"] = json!(self.resolve(payload, id)?);
                }
            }
        }
        Ok(())
    }
}

fn merge_record(rows: &mut Records, id: String, mut row: Value, node: bool) -> Result<()> {
    let fields = row.as_object_mut().ok_or("invalid structural fact")?;
    fields.remove("ordinal");
    fields.remove("factType");
    fields.remove("provenance");
    row["id"] = json!(id);
    // A contested marker cannot contribute a statement, even as the first
    // occurrence. An empty string is not a statement sighting.
    if node
        && (row["metadata"]["statement"] == ""
            || row["tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|tag| tag == "statement-divergent")))
        && let Some(metadata) = row["metadata"].as_object_mut()
    {
        metadata.remove("statement");
    }
    let Some(prior) = rows.get_mut(&id) else {
        rows.insert(id, row);
        return Ok(());
    };
    for key in ["kind", "name", "filePath", "boundedContext", "from", "to"] {
        if let Some(value) = row.get(key) {
            if prior.get(key).is_some_and(|v| v != value) {
                return Err(format!("FACT_ID_CONFLICT: {id} ({key})"));
            }
            prior[key] = value.clone();
        }
    }
    prior["evidence"]
        .as_array_mut()
        .ok_or("missing prior evidence")?
        .extend(
            row["evidence"]
                .as_array()
                .ok_or("missing fact evidence")?
                .iter()
                .cloned(),
        );
    let divergent = if node {
        // The compiler only sees its own declarations. Compare statements
        // across producers before the first-wins metadata merge hides one.
        let conflict = prior["metadata"]["statement"]
            .as_str()
            .zip(row["metadata"]["statement"].as_str())
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && a != b);
        let tags = prior["tags"].as_array_mut().ok_or("missing node tags")?;
        for tag in row["tags"].as_array().ok_or("invalid node tags")? {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
        let already_divergent = tags.iter().any(|tag| tag == "statement-divergent");
        if conflict && !already_divergent {
            tags.push(json!("statement-divergent"));
        }
        if conflict || already_divergent {
            tags.sort_by(|a, b| {
                a.as_str()
                    .unwrap_or_default()
                    .encode_utf16()
                    .cmp(b.as_str().unwrap_or_default().encode_utf16())
            });
        }
        conflict || already_divergent
    } else {
        false
    };
    let metadata = prior["metadata"]
        .as_object_mut()
        .ok_or("missing prior metadata")?;
    for (key, value) in row["metadata"].as_object().ok_or("missing metadata")? {
        if node && key == "statement" && divergent {
            continue;
        }
        if let Some(old) = metadata.get(key) {
            if old != value && !(node && key == "statement") {
                return Err(format!("FACT_ID_CONFLICT: {id} ({key})"));
            }
        } else {
            metadata.insert(key.clone(), value.clone());
        }
    }
    if divergent {
        metadata.remove("statement");
    }
    Ok(())
}

#[derive(Default)]
struct Fragments {
    nodes: Records,
    edges: Records,
    evidence: Records,
    authored: BTreeSet<String>,
}

impl Fragments {
    fn append(&mut self, path: &str, fact: &Value, ids: &EdgeIds) -> Result<()> {
        let refs = fact["evidence"]
            .as_array()
            .filter(|v| !v.is_empty())
            .ok_or("missing structural evidence")?;
        let file_evidence = [".py", ".ts", ".cts", ".mts"]
            .iter()
            .any(|ext| path.ends_with(ext))
            || path.ends_with(".rs")
                && matches!(
                    fact["kind"].as_str(),
                    Some("module" | "test" | "belongs_to")
                );
        for source in refs {
            if source["filePath"] != path || !file_evidence && source.get("startLine").is_none() {
                return Err(format!("unbound structural fact: {path}"));
            }
            let id = super::super::evidence_id(source, true)?;
            let mut item = source.clone();
            item["id"] = json!(id);
            if self.evidence.get(&id).is_some_and(|seen| seen != &item) {
                return Err("conflicting structural evidence".into());
            }
            self.evidence.insert(id, item);
        }
        match text(fact, "factType")? {
            "node" => {
                if fact.get("filePath").is_some_and(|v| v != path) {
                    return Err("misattributed structural node".into());
                }
                merge_record(
                    &mut self.nodes,
                    text(fact, "id")?.to_owned(),
                    fact.clone(),
                    true,
                )
            }
            "edge" => {
                let id = ids.resolve(fact, edge_id(fact, path)?)?;
                if fact["provenance"] == "authored" && !self.edges.contains_key(&id) {
                    self.authored.insert(id.clone());
                } else if fact["provenance"] != "authored" {
                    self.authored.remove(&id);
                }
                merge_record(&mut self.edges, id, fact.clone(), false)
            }
            _ => Err("invalid structural fact type".into()),
        }
    }
}

pub(super) fn structural(rows: &mut Value, sidecar: &Value, ids: &EdgeIds) -> Result<Vec<Value>> {
    let mut batches = Vec::new();
    for batch in sidecar["factBatches"]
        .as_array()
        .ok_or("missing fact batches")?
    {
        let rank = match batch["scope"]["language"].as_str() {
            Some("markdown") => 0,
            Some("sql") => 1,
            Some("python") => 2,
            Some("rust") => 3,
            _ => continue,
        };
        let path = batch["scope"]["selectedPaths"][0]
            .as_str()
            .ok_or("missing structural source")?;
        batches.push((rank, path, batch));
    }
    if batches.is_empty() {
        return Ok(vec![]);
    }
    batches.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.encode_utf16().cmp(b.1.encode_utf16()))
    });
    let mut merged = Fragments {
        nodes: take_rows(&mut rows["graph"]["nodes"])?,
        edges: take_rows(&mut rows["graph"]["edges"])?,
        evidence: take_rows(&mut rows["evidence"])?,
        ..Fragments::default()
    };
    for (_, path, batch) in batches {
        for fact in batch["facts"].as_array().ok_or("missing source facts")? {
            merged.append(path, fact, ids)?;
        }
    }
    let mut unresolved = Vec::new();
    for (id, edge) in &merged.edges {
        if !merged.nodes.contains_key(text(edge, "from")?) {
            return Err(format!("missing edge source: {id}"));
        }
        let to = text(edge, "to")?;
        if !merged.nodes.contains_key(to) {
            if !merged.authored.contains(id) {
                return Err(format!("missing edge target: {id}"));
            }
            // The unresolved-reference contract independently verifies the
            // historical short key. Do not publish an invalid reference.
            if ids.0.contains(&legacy_edge_id(edge)?) {
                return Err(format!("unresolved edge identity collision: {id}"));
            }
            unresolved.push(
                json!({"edgeId":id,"kind":edge["kind"],"from":edge["from"],"to":to,"missing":to}),
            );
        }
    }
    for link in &unresolved {
        merged.edges.remove(text(link, "edgeId")?);
    }
    rows["graph"]["nodes"] = ordered(merged.nodes);
    rows["graph"]["edges"] = ordered(merged.edges);
    rows["evidence"] = ordered(merged.evidence);
    Ok(unresolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compiler_edges(edges: &[Value]) -> crate::CapturedBatch {
        let facts = edges
            .iter()
            .map(|edge| crate::Fact::Edge {
                payload: edge.clone(),
            })
            .collect();
        crate::CapturedBatch {
            schema_version: 1,
            profile: "ordinary".into(),
            terminal: "complete".into(),
            complete: true,
            facts,
        }
    }

    #[test]
    fn colliding_memberships_are_order_independent_but_duplicates_and_forgeries_fail() -> Result<()>
    {
        let legacy = "edge:belongs_to:aaf2ebe6";
        let [a, b] = ["src/f7am8in.ts", "src/f10hpgyc.ts"].map(|path| {
            json!({
                "id":legacy, "factType":"edge", "kind":"belongs_to", "from":format!("mod:{path}"),
                "to":"repo:semctx", "evidence":[{"filePath":path,"sourceKind":"code"}]
            })
        });
        let keys = |edges: &[&Value]| {
            EdgeIds::from_sidecar(&json!({
                "factBatches":[{"scope":{"language":"typescript"},"facts":edges}]
            }))
        };
        assert_eq!(legacy_edge_id(&a)?, legacy);
        assert_eq!(legacy_edge_id(&b)?, legacy);
        let repeated = keys(&[&a, &a])?;
        assert_eq!(repeated.resolve(&a, legacy.into())?, legacy);
        let ids = keys(&[&a, &b])?;
        let reversed = keys(&[&b, &a])?;
        let mut distinct = BTreeSet::new();
        for edge in [&a, &b] {
            let id = ids.resolve(edge, legacy.into())?;
            assert_eq!(id, reversed.resolve(edge, legacy.into())?);
            assert!(id.starts_with("edge:belongs_to:aaf2ebe6:sha256:"));
            assert!(distinct.insert(id));
        }
        let mut duplicate = compiler_edges(&[a.clone(), a.clone(), b]);
        ids.apply_to_compiler(&mut duplicate)?;
        assert!(
            crate::project_batch(duplicate, true)
                .unwrap_err()
                .starts_with("duplicate fact")
        );
        let mut forged = a;
        forged["from"] = json!("mod:src/plain.ts");
        assert!(
            ids.apply_to_compiler(&mut compiler_edges(&[forged]))
                .is_err()
        );
        Ok(())
    }

    fn invariant(tag: &str, statement: &str) -> Value {
        json!({"kind":"invariant","name":"seats","tags":[tag],
            "metadata":{"statement":statement},"evidence":[{"filePath":tag}]})
    }

    #[test]
    fn disagreement_across_producers_is_sticky_and_order_independent() -> Result<()> {
        let id = "inv:seats";
        let code = invariant("from-code", "A");
        let sql = invariant("from-migration", "B");
        for (one, two) in [(&code, &sql), (&sql, &code)] {
            let mut rows = Records::new();
            for occurrence in [one, two, one] {
                merge_record(&mut rows, id.into(), occurrence.clone(), true)?;
            }
            assert_eq!(
                rows[id]["tags"],
                json!(["from-code", "from-migration", "statement-divergent"])
            );
            assert!(rows[id]["metadata"].get("statement").is_none());
            assert_eq!(rows[id]["evidence"].as_array().unwrap().len(), 3);
        }
        Ok(())
    }

    #[test]
    fn agreement_preserves_the_statement_and_prior_conflicts_cannot_be_undone() -> Result<()> {
        let id = "inv:seats";
        let mut rows = Records::new();
        for statement in ["", "A", "A"] {
            merge_record(
                &mut rows,
                id.into(),
                invariant("from-code", statement),
                true,
            )?;
        }
        assert_eq!(rows[id]["metadata"]["statement"], "A");
        assert_eq!(rows[id]["tags"], json!(["from-code"]));
        let mut mismatch = invariant("from-code", "B");
        mismatch["kind"] = json!("capability");
        assert!(merge_record(&mut rows, id.into(), mismatch, true).is_err());
        let mut contested = Records::new();
        merge_record(
            &mut contested,
            id.into(),
            invariant("statement-divergent", "A"),
            true,
        )?;
        assert!(contested[id]["metadata"].get("statement").is_none());
        merge_record(&mut contested, id.into(), invariant("from-code", "A"), true)?;
        assert!(contested[id]["metadata"].get("statement").is_none());
        Ok(())
    }

    #[test]
    fn both_colliding_rust_sources_keep_their_own_repository_edges() {
        let paths = [
            "rust/co-change/src/lib.rs",
            "rust/typescript-index/tests/acquisition.rs",
        ];
        let edges = paths.map(
            |path| json!({"kind":"belongs_to","from":format!("mod:{path}"),"to":"repo:semctx"}),
        );
        let mut ids = BTreeSet::new();
        for (path, edge) in paths.into_iter().zip(&edges) {
            assert_eq!(
                edge_id(edge, "legacy.py").unwrap(),
                "edge:belongs_to:fc85d08e"
            );
            let id = edge_id(edge, path).unwrap();
            assert_eq!(id, edge_id(edge, path).unwrap());
            assert!(ids.insert(id));
        }
    }
}
