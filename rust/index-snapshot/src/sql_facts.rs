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
    Ok(json!({
        "graph":{
            "nodes": snapshot.nodes.into_iter().map(node).collect::<Result<Vec<_>, _>>()?,
            "edges": snapshot.edges.into_iter().map(edge).collect::<Result<Vec<_>, _>>()?,
        },
        "claims": snapshot.claims.into_iter().map(claim).collect::<Result<Vec<_>, _>>()?,
        "evidence": snapshot.evidence.into_iter().map(evidence_record).collect::<Result<Vec<_>, _>>()?,
    }))
}

fn node(row: Row) -> Result<Value, InvalidRow> {
    let kind = text(&row, "kind")?;
    if !matches!(kind, "repository" | "migration" | "invariant") {
        return Err("unsupported SQL node kind".into());
    }
    let mut node = json!({
        "id": nonempty(&row, "id")?, "kind": kind, "name": text(&row, "name")?,
    });
    if let Some(path) = optional_text(&row, "file_path")? {
        node["filePath"] = json!(path);
    }
    if let Some(context) = optional_text(&row, "bounded_context")? {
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
    node["evidence"] = evidence(&row)?;
    node["tags"] = json!(strings(&row, "tags")?);
    node["metadata"] = metadata(&row)?;
    Ok(node)
}

fn edge(row: Row) -> Result<Value, InvalidRow> {
    let kind = text(&row, "kind")?;
    if !matches!(kind, "belongs_to" | "related_to") {
        return Err("unsupported SQL edge kind".into());
    }
    Ok(json!({
        "id": nonempty(&row, "id")?, "kind": kind,
        "from": nonempty(&row, "from_id")?, "to":nonempty(&row, "to_id")?,
        "evidence": evidence(&row)?, "metadata": metadata(&row)?,
    }))
}

fn evidence_record(row: Row) -> Result<Value, InvalidRow> {
    if text(&row, "source_kind")? != "code" {
        return Err("unsupported SQL evidence source".into());
    }
    let mut output = json!({
        "id": nonempty(&row, "id")?, "filePath": text(&row, "file_path")?,
    });
    for (column, field) in [("start_line", "startLine"), ("end_line", "endLine")] {
        match row.get(column) {
            Some(Value::Null) => {}
            Some(value) if valid_line(value) => output[field] = value.clone(),
            _ => return Err("invalid evidence line".into()),
        }
    }
    output["sourceKind"] = json!("code");
    if let Some(excerpt) = optional_text(&row, "excerpt")? {
        output["excerpt"] = json!(excerpt);
    }
    Ok(output)
}

fn claim(row: Row) -> Result<Value, InvalidRow> {
    let kind = text(&row, "kind")?;
    let status = text(&row, "verification_status")?;
    if kind != "invariant" || status != "inferred" {
        return Err("unsupported SQL claim".into());
    }
    let mut claim = json!({
        "id": nonempty(&row, "id")?, "kind": kind, "statement": text(&row, "statement")?,
        "subjectNodeIds": strings(&row, "subject_node_ids")?, "evidenceIds": strings(&row, "evidence_ids")?,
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
        if let Some(date) = optional_text(&row, column)? {
            claim[field] = json!(date);
        }
    }
    claim["tags"] = json!(strings(&row, "tags")?);
    Ok(claim)
}

fn evidence(row: &Row) -> Result<Value, InvalidRow> {
    let refs: Value = serde_json::from_str(text(row, "evidence")?)?;
    let members = refs
        .as_array()
        .ok_or("evidence references must be an array")?;
    for reference in members {
        let fields = reference.as_object().ok_or("invalid evidence reference")?;
        if text(fields, "sourceKind")? != "code"
            || fields.get("filePath").and_then(Value::as_str).is_none()
            || fields
                .get("excerpt")
                .is_some_and(|value| !value.is_string())
            || ["startLine", "endLine"]
                .into_iter()
                .any(|key| fields.get(key).is_some_and(|value| !valid_line(value)))
        {
            return Err("unsupported SQL evidence reference".into());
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
