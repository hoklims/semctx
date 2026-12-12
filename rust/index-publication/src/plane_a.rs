use std::collections::BTreeMap;

use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};

use crate::{hexadecimal, publication::domain_hash};

type Failure = Box<dyn std::error::Error>;

fn compare_text(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn normalize_path(value: &mut Value) -> Result<(), Failure> {
    if let Some(path) = value.get("filePath") {
        value["filePath"] = json!(
            path.as_str()
                .ok_or("invalid evidence path")?
                .replace('\\', "/")
        );
    }
    Ok(())
}

fn sort_strings(value: &mut Value) -> Result<(), Failure> {
    let strings = value.as_array_mut().ok_or("invalid string array")?;
    if strings.iter().any(|entry| !entry.is_string()) {
        return Err("invalid string array member".into());
    }
    strings.sort_by(|left, right| {
        compare_text(
            left.as_str().unwrap_or_default(),
            right.as_str().unwrap_or_default(),
        )
    });
    Ok(())
}

fn sort_objects(values: Vec<Value>, by_id: bool) -> Result<Vec<Value>, Failure> {
    let mut keyed = values
        .into_iter()
        .map(|value| {
            let id = if by_id {
                value["id"]
                    .as_str()
                    .ok_or("missing fact identifier")?
                    .to_owned()
            } else {
                String::new()
            };
            Ok((id, canonical_json(&value)?, value))
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    keyed.sort_by(|left, right| {
        compare_text(&left.0, &right.0).then_with(|| compare_text(&left.1, &right.1))
    });
    Ok(keyed.into_iter().map(|(_, _, value)| value).collect())
}

fn array(value: &Value, field: &str) -> Result<Vec<Value>, Failure> {
    value[field]
        .as_array()
        .cloned()
        .ok_or_else(|| format!("missing array {field}").into())
}

fn normalize_nested_evidence(container: &mut Value) -> Result<(), Failure> {
    let mut evidence = array(container, "evidence")?;
    for reference in &mut evidence {
        normalize_path(reference)?;
    }
    container["evidence"] = json!(sort_objects(evidence, false)?);
    Ok(())
}

pub fn repository_facts_hash(rows: &Value) -> Result<String, Failure> {
    let mut nodes = array(&rows["graph"], "nodes")?;
    let mut edges = array(&rows["graph"], "edges")?;
    for node in &mut nodes {
        normalize_path(node)?;
        normalize_nested_evidence(node)?;
        sort_strings(&mut node["tags"])?;
    }
    for edge in &mut edges {
        normalize_nested_evidence(edge)?;
    }
    let graph_hash = domain_hash(
        "repository-graph",
        &json!({
            "nodes": sort_objects(nodes, true)?, "edges": sort_objects(edges, true)?
        }),
    )
    .map_err(|error| format!("{error:?}"))?;

    let mut claims = array(rows, "claims")?;
    let mut evidence = array(rows, "evidence")?;
    for claim in &mut claims {
        for field in ["subjectNodeIds", "evidenceIds", "tags"] {
            sort_strings(&mut claim[field])?;
        }
    }
    for record in &mut evidence {
        normalize_path(record)?;
    }

    domain_hash("repository-facts", &json!({
        "graphHash": graph_hash, "claims": sort_objects(claims, true)?, "evidence": sort_objects(evidence, true)?
    })).map_err(|error| format!("{error:?}").into())
}

pub struct PlaneAMetadata {
    pub graph_hash: String,
    pub snapshot_hash: String,
    pub metadata: BTreeMap<String, String>,
}

pub fn prepare_plane_a(
    rows: &Value,
    sidecar: &Value,
    workspace: &Value,
    references: &Value,
    captured_at: &str,
    head_commit: &str,
) -> Result<PlaneAMetadata, Failure> {
    prepare_plane_a_with_head(
        rows,
        sidecar,
        workspace,
        references,
        captured_at,
        Some(head_commit),
    )
}

pub fn prepare_plane_a_with_head(
    rows: &Value,
    sidecar: &Value,
    workspace: &Value,
    references: &Value,
    captured_at: &str,
    head_commit: Option<&str>,
) -> Result<PlaneAMetadata, Failure> {
    let repository_id = workspace["repositoryId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("missing workspace repository identity")?;
    if !captured_at.ends_with('Z')
        || head_commit.is_some_and(|head| !matches!(head.len(), 40 | 64) || !hexadecimal(head))
        || !references.is_array()
        || sidecar["schemaVersion"] != 1
        || workspace["schemaVersion"] != 1
        || sidecar["scope"]["repositoryIdentity"].as_str() != Some(repository_id)
    {
        return Err("unsupported Plane A publication inputs".into());
    }
    let graph_hash = repository_facts_hash(rows)?;
    let unresolved_hash = digest_canonical(references)?;
    let registry = json!({
        "schemaVersion": 1, "kind": "plane_a_unresolved_reference_index",
        "indexHash": unresolved_hash, "references": references,
    });
    let snapshot = json!({
        "schemaVersion": 1, "capturedAt": captured_at, "repositoryGraphHash": graph_hash,
        "sidecarDigest": digest_canonical(sidecar)?, "workspaceDigest": digest_canonical(workspace)?,
        "unresolvedReferenceIndexHash": unresolved_hash, "sidecar": sidecar, "workspace": workspace,
    });
    let snapshot_hash = digest_canonical(&snapshot)?;
    let metadata = BTreeMap::from([
        ("indexed_at".to_owned(), captured_at.to_owned()),
        (
            "indexed_commit".to_owned(),
            head_commit.unwrap_or_default().to_owned(),
        ),
        (
            "indexed_repository_graph_hash".to_owned(),
            graph_hash.clone(),
        ),
        ("plane_a_index_snapshot_v1".to_owned(), snapshot.to_string()),
        (
            "plane_a_unresolved_reference_index_v1".to_owned(),
            registry.to_string(),
        ),
    ]);
    Ok(PlaneAMetadata {
        graph_hash,
        snapshot_hash,
        metadata,
    })
}
