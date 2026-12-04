use crate::sidecar::{self, Capture, Failure, compare_text, text};
use semctx_canonical::canonical_json;
use semctx_index_publication::prepare_plane_a;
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
    if args.workspace != expected_workspace {
        return Err("workspace projection requires the reference".into());
    }
    let metadata = prepare_plane_a(
        &args.rows,
        &sidecar,
        &expected_workspace,
        args.rows.get("unresolvedReferences").unwrap_or(&json!([])),
        &args.captured_at,
        &args.head_commit,
    )?;

    Ok(json!({
        "planeAIndexSnapshotHash": metadata.snapshot_hash,
        "repositoryGraphHash": metadata.graph_hash,
        "analysisInputHash": analysis_input_hash,
        "metadata": metadata.metadata,
    }))
}
