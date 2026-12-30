use crate::{IndexHealthSnapshot, read_checkpointed_index_health_snapshot};
use serde_json::{Map, Value, json};
use std::io;
use std::path::Path;

type Row = Map<String, Value>;
type InvalidRow = Box<dyn std::error::Error>;

pub fn read_sql_facts(root: &Path) -> Result<Value, InvalidRow> {
    let snapshot = read_checkpointed_index_health_snapshot(root)
        .map_err(|error| io::Error::other(format!("cannot read checkpointed index: {error:?}")))?;
    decode_sql_facts(snapshot)
}

pub fn decode_sql_facts(snapshot: IndexHealthSnapshot) -> Result<Value, InvalidRow> {
    decode_sql_fact_rows(
        snapshot.nodes,
        snapshot.edges,
        snapshot.evidence,
        snapshot.claims,
    )
}

pub fn decode_sql_fact_rows(
    nodes: Vec<Row>,
    edges: Vec<Row>,
    evidence: Vec<Row>,
    claims: Vec<Row>,
) -> Result<Value, InvalidRow> {
    decode_facts(&nodes, &edges, &evidence, &claims, FactScope::Sql)
}

pub fn decode_index_facts(snapshot: IndexHealthSnapshot) -> Result<Value, InvalidRow> {
    decode_index_fact_rows(
        snapshot.nodes,
        snapshot.edges,
        snapshot.evidence,
        snapshot.claims,
    )
}

pub fn decode_repository_facts(snapshot: IndexHealthSnapshot) -> Result<Value, InvalidRow> {
    decode_facts(
        &snapshot.nodes,
        &snapshot.edges,
        &snapshot.evidence,
        &snapshot.claims,
        FactScope::Repository,
    )
}

pub fn decode_index_fact_rows(
    nodes: Vec<Row>,
    edges: Vec<Row>,
    evidence: Vec<Row>,
    claims: Vec<Row>,
) -> Result<Value, InvalidRow> {
    decode_facts(&nodes, &edges, &evidence, &claims, FactScope::Index)
}

pub fn decode_typescript_root_adr_rows(
    nodes: Vec<Row>,
    edges: Vec<Row>,
    evidence: Vec<Row>,
    claims: Vec<Row>,
) -> Result<Value, InvalidRow> {
    decode_facts(
        &nodes,
        &edges,
        &evidence,
        &claims,
        FactScope::TypeScriptRootAdr,
    )
}

pub fn decode_markdown_relation_facts(snapshot: IndexHealthSnapshot) -> Result<Value, InvalidRow> {
    decode_markdown_relation_rows(
        snapshot.nodes,
        snapshot.edges,
        snapshot.evidence,
        snapshot.claims,
    )
}

pub fn decode_markdown_relation_rows(
    nodes: Vec<Row>,
    edges: Vec<Row>,
    evidence: Vec<Row>,
    claims: Vec<Row>,
) -> Result<Value, InvalidRow> {
    decode_facts(
        &nodes,
        &edges,
        &evidence,
        &claims,
        FactScope::MarkdownRelations,
    )
}

pub fn decode_sql_inspection_facts(snapshot: IndexHealthSnapshot) -> Result<Value, InvalidRow> {
    decode_snapshot(&snapshot, FactScope::Repository)
}

pub fn decode_index_inspection_facts(snapshot: IndexHealthSnapshot) -> Result<Value, InvalidRow> {
    decode_snapshot(&snapshot, FactScope::Repository)
}

fn decode_snapshot(snapshot: &IndexHealthSnapshot, scope: FactScope) -> Result<Value, InvalidRow> {
    decode_facts(
        &snapshot.nodes,
        &snapshot.edges,
        &snapshot.evidence,
        &snapshot.claims,
        scope,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FactScope {
    Repository,
    Sql,
    Index,
    TypeScriptRootAdr,
    MarkdownRelations,
}

impl FactScope {
    fn unsupported(self, field: &str) -> InvalidRow {
        let scope = match self {
            Self::Repository => "repository",
            Self::Sql => "SQL",
            Self::Index => "indexed",
            Self::TypeScriptRootAdr => "TypeScript root ADR",
            Self::MarkdownRelations => "Markdown relation",
        };
        format!("unsupported {scope} {field}").into()
    }

    fn supports_source(self, kind: &str) -> bool {
        match self {
            Self::Repository => matches!(
                kind,
                "code" | "test" | "document" | "git" | "runtime" | "manual"
            ),
            Self::Sql => kind == "code",
            Self::Index | Self::TypeScriptRootAdr => matches!(kind, "code" | "test" | "document"),
            Self::MarkdownRelations => matches!(kind, "code" | "document"),
        }
    }

    fn index_like(self) -> bool {
        matches!(self, Self::Index | Self::TypeScriptRootAdr)
    }

    fn supports_node(self, kind: &str) -> bool {
        if self == Self::Repository {
            return matches!(
                kind,
                "repository"
                    | "package"
                    | "module"
                    | "symbol"
                    | "type"
                    | "function"
                    | "class"
                    | "interface"
                    | "enum"
                    | "test"
                    | "migration"
                    | "document"
                    | "contract"
                    | "invariant"
                    | "capability"
                    | "bounded_context"
                    | "decision"
                    | "risk"
                    | "external_integration"
            );
        }
        if self == Self::MarkdownRelations {
            return matches!(
                kind,
                "repository"
                    | "document"
                    | "migration"
                    | "capability"
                    | "invariant"
                    | "decision"
                    | "bounded_context"
            );
        }
        (self == Self::TypeScriptRootAdr && kind == "decision")
            || matches!(kind, "repository" | "migration" | "invariant")
            || self.index_like()
                && matches!(
                    kind,
                    "module"
                        | "function"
                        | "class"
                        | "interface"
                        | "type"
                        | "enum"
                        | "test"
                        | "document"
                )
    }

    fn supports_edge(self, kind: &str) -> bool {
        if self == Self::Repository {
            return matches!(
                kind,
                "imports"
                    | "exports"
                    | "calls"
                    | "references"
                    | "extends"
                    | "implements"
                    | "declares"
                    | "tested_by"
                    | "covers"
                    | "depends_on"
                    | "belongs_to"
                    | "implements_capability"
                    | "constrained_by"
                    | "verifies"
                    | "documents"
                    | "decides"
                    | "changes"
                    | "contradicts"
                    | "related_to"
            );
        }
        if self == Self::MarkdownRelations {
            return matches!(
                kind,
                "belongs_to" | "documents" | "decides" | "contradicts" | "related_to"
            );
        }
        (self == Self::TypeScriptRootAdr && kind == "decides")
            || matches!(kind, "belongs_to" | "related_to")
            || self.index_like()
                && matches!(
                    kind,
                    "imports"
                        | "exports"
                        | "calls"
                        | "references"
                        | "extends"
                        | "implements"
                        | "declares"
                        | "tested_by"
                        | "covers"
                        | "depends_on"
                        | "constrained_by"
                )
    }

    fn supports_claim(self, kind: &str, status: &str) -> bool {
        if self == Self::Repository {
            return matches!(
                kind,
                "contract"
                    | "invariant"
                    | "decision"
                    | "capability"
                    | "behavior"
                    | "risk"
                    | "ownership"
                    | "deprecation"
                    | "assumption"
            ) && matches!(
                status,
                "unverified"
                    | "inferred"
                    | "documented"
                    | "tested"
                    | "statically_verified"
                    | "runtime_verified"
                    | "contradicted"
                    | "deprecated"
            );
        }
        if self == Self::MarkdownRelations {
            return matches!(
                (kind, status),
                ("invariant" | "decision", "documented")
                    | ("capability" | "invariant", "inferred")
                    | ("deprecation", "deprecated")
                    | ("assumption", "contradicted")
            );
        }
        (self == Self::TypeScriptRootAdr && (kind, status) == ("decision", "documented"))
            || (kind, status) == ("invariant", "inferred")
            || self.index_like()
                && matches!(
                    (kind, status),
                    ("behavior", "tested") | ("contract", "statically_verified")
                )
    }
}

fn decode_facts(
    nodes: &[Row],
    edges: &[Row],
    evidence: &[Row],
    claims: &[Row],
    scope: FactScope,
) -> Result<Value, InvalidRow> {
    Ok(json!({
        "graph":{
            "nodes": nodes.iter().map(|row| node(row, scope)).collect::<Result<Vec<_>, _>>()?,
            "edges": edges.iter().map(|row| edge(row, scope)).collect::<Result<Vec<_>, _>>()?,
        },
        "claims": claims.iter().map(|row| claim(row, scope)).collect::<Result<Vec<_>, _>>()?,
        "evidence": evidence.iter().map(|row| evidence_record(row, scope)).collect::<Result<Vec<_>, _>>()?,
    }))
}

fn node(row: &Row, scope: FactScope) -> Result<Value, InvalidRow> {
    let kind = text(row, "kind")?;
    if !scope.supports_node(kind) {
        return Err(scope.unsupported("node kind"));
    }
    let mut node = json!({
        "id": nonempty(row, "id")?, "kind": kind, "name": text(row, "name")?,
    });
    if let Some(path) = optional_text(row, "file_path")? {
        node["filePath"] = json!(path);
    }
    if let Some(context) = optional_text(row, "bounded_context")? {
        node["boundedContext"] = json!(context);
    }
    match row.get("exported") {
        Some(Value::Null) => {}
        Some(value) => match value.as_u64() {
            Some(0) => node["exported"] = Value::Bool(false),
            Some(1) => node["exported"] = Value::Bool(true),
            _ => return Err("invalid exported value".into()),
        },
        None => return Err("missing exported value".into()),
    }
    node["evidence"] = evidence(row, scope)?;
    node["tags"] = json!(strings(row, "tags")?);
    node["metadata"] = metadata(row)?;
    Ok(node)
}

fn edge(row: &Row, scope: FactScope) -> Result<Value, InvalidRow> {
    let kind = text(row, "kind")?;
    if !scope.supports_edge(kind) {
        return Err(scope.unsupported("edge kind"));
    }
    Ok(json!({
        "id": nonempty(row, "id")?, "kind": kind,
        "from": nonempty(row, "from_id")?, "to":nonempty(row, "to_id")?,
        "evidence": evidence(row, scope)?, "metadata": metadata(row)?,
    }))
}

fn evidence_record(row: &Row, scope: FactScope) -> Result<Value, InvalidRow> {
    let source = text(row, "source_kind")?;
    if !scope.supports_source(source) {
        return Err(scope.unsupported("evidence source"));
    }
    let mut output = json!({
        "id": nonempty(row, "id")?, "filePath": text(row, "file_path")?,
    });
    for (column, field) in [("start_line", "startLine"), ("end_line", "endLine")] {
        match row.get(column) {
            Some(Value::Null) => {}
            Some(value) if valid_line(value) => output[field] = value.clone(),
            _ => return Err("invalid evidence line".into()),
        }
    }
    output["sourceKind"] = json!(source);
    if let Some(excerpt) = optional_text(row, "excerpt")? {
        output["excerpt"] = json!(excerpt);
    }
    Ok(output)
}

fn claim(row: &Row, scope: FactScope) -> Result<Value, InvalidRow> {
    let kind = text(row, "kind")?;
    let status = text(row, "verification_status")?;
    if !scope.supports_claim(kind, status) {
        return Err(scope.unsupported("claim"));
    }
    let mut claim = json!({
        "id": nonempty(row, "id")?, "kind": kind, "statement": text(row, "statement")?,
        "subjectNodeIds": strings(row, "subject_node_ids")?, "evidenceIds": strings(row, "evidence_ids")?,
    });
    for field in ["authority", "freshness", "confidence"] {
        let value = row.get(field).ok_or("claim score absent")?;
        if !value
            .as_f64()
            .is_some_and(|number| (0.0..=1.0).contains(&number))
        {
            return Err("invalid claim score".into());
        }
        claim[field] = value.clone();
    }
    claim["verificationStatus"] = json!(status);
    for (column, field) in [("valid_from", "validFrom"), ("valid_until", "validUntil")] {
        if let Some(date) = optional_text(row, column)? {
            claim[field] = json!(date);
        }
    }
    claim["tags"] = json!(strings(row, "tags")?);
    Ok(claim)
}

fn evidence(row: &Row, scope: FactScope) -> Result<Value, InvalidRow> {
    let refs: Value = serde_json::from_str(text(row, "evidence")?)?;
    let members = refs
        .as_array()
        .ok_or("evidence references must be an array")?;
    for reference in members {
        let fields = reference.as_object().ok_or("invalid evidence reference")?;
        if !scope.supports_source(text(fields, "sourceKind")?)
            || fields.get("filePath").and_then(Value::as_str).is_none()
            || fields
                .get("excerpt")
                .is_some_and(|value| !value.is_string())
            || ["startLine", "endLine"]
                .into_iter()
                .any(|key| fields.get(key).is_some_and(|value| !valid_line(value)))
        {
            return Err(scope.unsupported("evidence reference"));
        }
    }
    Ok(refs)
}

fn valid_line(value: &Value) -> bool {
    value
        .as_u64()
        .is_some_and(|line| (1..(1 << 53)).contains(&line))
}

fn strings(row: &Row, field: &str) -> Result<Vec<String>, InvalidRow> {
    Ok(serde_json::from_str(text(row, field)?)?)
}

fn metadata(row: &Row) -> Result<Value, InvalidRow> {
    let metadata: Value = serde_json::from_str(text(row, "metadata")?)?;
    if !metadata.as_object().is_some_and(|fields| {
        fields
            .values()
            .all(|value| value.is_string() || value.is_boolean() || value.is_number())
    }) {
        return Err("invalid metadata".into());
    }
    Ok(metadata)
}

fn text<'a>(row: &'a Row, field: &str) -> Result<&'a str, InvalidRow> {
    row.get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("invalid text column: {field}").into())
}

fn nonempty<'a>(row: &'a Row, field: &str) -> Result<&'a str, InvalidRow> {
    let value = text(row, field)?;
    if value.is_empty() {
        return Err(format!("empty text column: {field}").into());
    }
    Ok(value)
}

fn optional_text<'a>(row: &'a Row, field: &str) -> Result<Option<&'a str>, InvalidRow> {
    if row.get(field).is_some_and(Value::is_null) {
        Ok(None)
    } else {
        Ok(Some(text(row, field)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pairs: &[(&str, Value)]) -> Row {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    fn adr0038_snapshot() -> IndexHealthSnapshot {
        IndexHealthSnapshot {
            plane_a_index_snapshot: None,
            control_index_snapshot: None,
            unresolved_reference_index: None,
            observed_hunk_index: None,
            attestation_index: None,
            schema_version: Some("1".to_owned()),
            nodes: vec![
                row(&[
                    ("id", json!("pkg:core")),
                    ("kind", json!("package")),
                    ("name", json!("core")),
                    ("file_path", json!("Cargo.toml")),
                    ("bounded_context", Value::Null),
                    ("exported", json!(1)),
                    ("tags", json!("[]")),
                    ("evidence", json!("[]")),
                    ("metadata", json!("{}")),
                ]),
                row(&[
                    ("id", json!("sym:symbol:src/lib.rs:Engine.run")),
                    ("kind", json!("symbol")),
                    ("name", json!("impl Engine::run")),
                    ("file_path", json!("src/lib.rs")),
                    ("bounded_context", json!("bc:core")),
                    ("exported", json!(1)),
                    ("tags", json!("[]")),
                    ("evidence", json!("[]")),
                    ("metadata", json!("{}")),
                ]),
                row(&[
                    ("id", json!("cap:exec")),
                    ("kind", json!("capability")),
                    ("name", json!("exec")),
                    ("file_path", Value::Null),
                    ("bounded_context", Value::Null),
                    ("exported", Value::Null),
                    ("tags", json!("[]")),
                    ("evidence", json!("[]")),
                    ("metadata", json!("{}")),
                ]),
                row(&[
                    ("id", json!("risk:drift")),
                    ("kind", json!("risk")),
                    ("name", json!("drift")),
                    ("file_path", Value::Null),
                    ("bounded_context", Value::Null),
                    ("exported", Value::Null),
                    ("tags", json!("[]")),
                    ("evidence", json!("[]")),
                    ("metadata", json!("{}")),
                ]),
            ],
            edges: vec![row(&[
                ("id", json!("edge:impl-cap")),
                ("kind", json!("implements_capability")),
                ("from_id", json!("sym:symbol:src/lib.rs:Engine.run")),
                ("to_id", json!("cap:exec")),
                ("evidence", json!("[]")),
                ("metadata", json!("{}")),
            ])],
            evidence: vec![row(&[
                ("id", json!("ev:manual:note:1:1")),
                ("file_path", json!("note")),
                ("start_line", json!(1)),
                ("end_line", json!(1)),
                ("source_kind", json!("manual")),
                ("excerpt", Value::Null),
            ])],
            claims: vec![row(&[
                ("id", json!("claim:risk")),
                ("kind", json!("risk")),
                ("statement", json!("drift risk")),
                (
                    "subject_node_ids",
                    json!(r#"["sym:symbol:src/lib.rs:Engine.run"]"#),
                ),
                ("evidence_ids", json!(r#"["ev:manual:note:1:1"]"#)),
                ("authority", json!(0.8)),
                ("freshness", json!(0.9)),
                ("confidence", json!(0.7)),
                ("verification_status", json!("contradicted")),
                ("valid_from", Value::Null),
                ("valid_until", Value::Null),
                ("tags", json!("[]")),
            ])],
        }
    }

    #[test]
    fn inspection_decoders_accept_full_adr0038_facts_and_reject_unknown_kinds() {
        let snap = adr0038_snapshot();
        let sql_decoded = decode_sql_inspection_facts(snap.clone()).unwrap();
        let idx_decoded = decode_index_inspection_facts(snap.clone()).unwrap();
        assert_eq!(sql_decoded, idx_decoded);
        assert_eq!(sql_decoded["graph"]["nodes"].as_array().unwrap().len(), 4);
        assert_eq!(
            sql_decoded["graph"]["edges"][0]["kind"],
            "implements_capability"
        );
        assert_eq!(sql_decoded["claims"][0]["kind"], "risk");
        assert_eq!(
            sql_decoded["claims"][0]["verificationStatus"],
            "contradicted"
        );

        let mut bad = snap;
        bad.nodes[0].insert("kind".to_owned(), json!("not_a_node_kind"));
        assert!(decode_sql_inspection_facts(bad.clone()).is_err());
        assert!(decode_index_inspection_facts(bad).is_err());
    }
}
