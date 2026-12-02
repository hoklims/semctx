use crate::sidecar::{self, Capture, Failure, compare_text, text};
use semctx_canonical::{canonical_json, digest_canonical};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MetadataCapture {
    #[serde(flatten)]
    capture: Capture,
    rows: Value,
    workspace: Value,
    captured_at: String,
    head_commit: String,
}

fn hash(domain: &str, payload: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(format!("semctx:{domain}:v1\0"));
    digest.update(payload.as_bytes());
    format!("sha256:{:x}", digest.finalize())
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
                text(&value, "id")?.to_owned()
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
    let graph_hash = hash(
        "repository-graph",
        &canonical_json(&json!({
            "nodes": sort_objects(nodes, true)?, "edges": sort_objects(edges, true)?
        }))?,
    );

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

    Ok(hash(
        "repository-facts",
        &canonical_json(&json!({
            "graphHash": graph_hash, "claims": sort_objects(claims, true)?, "evidence": sort_objects(evidence, true)?
        }))?,
    ))
}

pub(crate) fn hash_analysis_capture(
    config: &Value,
    files: &[sidecar::SourceInput],
) -> Result<String, Failure> {
    let mut files: Vec<_> = files.iter().collect();
    files.sort_by(|left, right| compare_text(&left.rel_path, &right.rel_path));
    let files: Vec<_> = files
        .into_iter()
        .map(|file| {
            json!({
                "path": file.rel_path,
                "role": file.role,
                "contentHash": hash("analysis-input-content", &file.content.replace("\r\n", "\n"))
            })
        })
        .collect();
    Ok(hash(
        "analysis-input-manifest",
        &canonical_json(&json!({ "config": config, "files": files }))?,
    ))
}

pub(crate) fn build(args: MetadataCapture) -> Result<Value, Failure> {
    let analysis_input_hash = hash_analysis_capture(&args.capture.config, &args.capture.files)?;
    let sidecar = sidecar::build(args.capture)?;
    let repository_id = text(&sidecar["scope"], "repositoryIdentity")?;
    let expected_workspace = json!({
        "schemaVersion": 1, "repositoryId": repository_id,
        "nodes": [], "edges": [], "candidates": [], "diagnostics": []
    });
    let head = &args.head_commit;
    if args.workspace != expected_workspace
        || !args.captured_at.ends_with('Z')
        || !matches!(head.len(), 40 | 64)
        || !head
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("outside bounded ordinary SQL metadata capture".into());
    }

    let repository_graph_hash = repository_facts_hash(&args.rows)?;
    let references = json!([]);
    let unresolved_hash = digest_canonical(&references)?;
    let unresolved = json!({
        "schemaVersion": 1, "kind": "plane_a_unresolved_reference_index",
        "indexHash": unresolved_hash, "references": references
    });
    let snapshot = json!({
        "schemaVersion": 1,
        "capturedAt": args.captured_at,
        "repositoryGraphHash": repository_graph_hash,
        "sidecarDigest": digest_canonical(&sidecar)?,
        "workspaceDigest": digest_canonical(&expected_workspace)?,
        "unresolvedReferenceIndexHash": unresolved_hash,
        "sidecar": sidecar,
        "workspace": expected_workspace
    });

    Ok(json!({
        "planeAIndexSnapshotHash": digest_canonical(&snapshot)?,
        "repositoryGraphHash": repository_graph_hash,
        "analysisInputHash": analysis_input_hash,
        "metadata": {
            "indexed_at": args.captured_at,
            "indexed_commit": args.head_commit,
            "indexed_repository_graph_hash": repository_graph_hash,
            "plane_a_index_snapshot_v1": serde_json::to_string(&snapshot)?,
            "plane_a_unresolved_reference_index_v1": serde_json::to_string(&unresolved)?
        }
    }))
}
