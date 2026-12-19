use std::fs;
use std::path::Path;

use semctx_canonical::digest_canonical;
use semctx_index_publication::{IndexedInputs, ObservedInputs, SealInput, assemble_seal};
use semctx_index_snapshot::{
    IndexHealthSnapshot, decode_index_facts, decode_markdown_relation_facts,
    read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};

use crate::index_v2_shared::{CLEAN_WORKING_DIFF, REMEDY, canonical_recorded_time};

pub(crate) type Failure = Box<dyn std::error::Error>;

#[cfg(all(
    feature = "python-index-workspace-first-probe",
    any(
        unix,
        all(
            windows,
            feature = "native-only",
            feature = "python-index-windows-first-record-proof"
        )
    )
))]
pub(crate) struct RecordedPythonWorkspace {
    pub(crate) status: Value,
    pub(crate) plane: Value,
    pub(crate) verification: semctx_verify_diff::LegacyVerification,
}

pub(crate) fn parse_meta(raw: Option<&str>) -> Result<Value, Failure> {
    Ok(serde_json::from_str(
        raw.ok_or("missing snapshot metadata")?,
    )?)
}

pub(crate) fn read_plane_binding(
    snapshot: &IndexHealthSnapshot,
    indexed: &IndexedInputs,
) -> Result<Value, Failure> {
    read_plane_binding_for_references(snapshot, indexed, &json!([]))
}

pub(crate) fn read_plane_binding_for_references(
    snapshot: &IndexHealthSnapshot,
    indexed: &IndexedInputs,
    references: &Value,
) -> Result<Value, Failure> {
    let plane = parse_meta(snapshot.plane_a_index_snapshot.as_deref())?;
    let registry = parse_meta(snapshot.unresolved_reference_index.as_deref())?;
    let registry_hash = digest_canonical(references)?;
    if indexed.schema_version != 2
        || indexed.attestation_set_hash.is_some()
        || snapshot.attestation_index.is_some()
        || plane["schemaVersion"] != 1
        || plane["sidecarDigest"] != digest_canonical(&plane["sidecar"])?
        || plane["workspaceDigest"] != digest_canonical(&plane["workspace"])?
        || digest_canonical(&plane)? != indexed.inputs.plane_a_index_snapshot_hash
        || plane["unresolvedReferenceIndexHash"] != registry_hash
        || registry["schemaVersion"] != 1
        || registry["kind"] != "plane_a_unresolved_reference_index"
        || registry["indexHash"] != registry_hash
        || registry["references"] != *references
    {
        return Err("unsupported or unbound persisted SQL index".into());
    }
    Ok(plane)
}

pub(crate) fn verify_index_binding(
    snapshot: &IndexHealthSnapshot,
    indexed: &IndexedInputs,
    expected: &semctx_sql_index::PreparedIndex,
) -> Result<Value, Failure> {
    let plane = read_plane_binding_for_references(
        snapshot,
        indexed,
        expected
            .rows
            .get("unresolvedReferences")
            .unwrap_or(&json!([])),
    )?;
    let observed = parse_meta(snapshot.observed_hunk_index.as_deref())?;
    let expected_observed = parse_meta(
        expected
            .metadata
            .get("control_observed_hunks_v1")
            .map(String::as_str),
    )?;
    if observed != expected_observed
        || observed["indexHash"] != indexed.observed_hunk_index_hash
        || observed["workingDiffHash"].as_str() != indexed.inputs.working_diff_hash.as_deref()
    {
        return Err("invalid persisted observed-hunk index".into());
    }
    Ok(plane)
}

pub(crate) fn read_index(root: &Path) -> Result<(IndexHealthSnapshot, IndexedInputs), Failure> {
    let snapshot =
        read_checkpointed_index_health_snapshot(root).map_err(|error| format!("{error:?}"))?;
    let indexed: IndexedInputs = serde_json::from_str(
        snapshot
            .control_index_snapshot
            .as_deref()
            .ok_or("missing control record")?,
    )?;
    if !canonical_recorded_time(&indexed.captured_at) {
        return Err("unsupported control capture time".into());
    }
    Ok((snapshot, indexed))
}

pub(crate) fn assess_checkpointed_index(
    snapshot: IndexHealthSnapshot,
    indexed: IndexedInputs,
    expected: &semctx_sql_index::PreparedIndex,
    git_evidence: &Value,
) -> Result<(Value, Value), Failure> {
    let current = |key| -> Result<String, Failure> {
        expected.seal[key]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("missing observed seal field: {key}").into())
    };
    let head_commit = expected.seal["headAtCapture"]
        .as_str()
        .ok_or("missing observed head")?;
    if git_evidence["headCommit"] != head_commit {
        return Err("independent Git observations disagree".into());
    }
    let plane = verify_index_binding(&snapshot, &indexed, expected)?;
    let expected_plane = parse_meta(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .map(String::as_str),
    )?;
    if plane != expected_plane {
        return Err("unsupported Plane A capture".into());
    }
    let store_schema_version = snapshot
        .schema_version
        .as_deref()
        .ok_or("missing schema version")?
        .parse()?;
    let plane_a_index_snapshot_hash = indexed.inputs.plane_a_index_snapshot_hash.clone();
    let rows = if expected.rows.get("unresolvedReferences").is_some() {
        decode_markdown_relation_facts(snapshot)?
    } else {
        decode_index_facts(snapshot)?
    };
    let repository_graph_hash = semctx_index_publication::repository_facts_hash(&rows)?;
    let seal = assemble_seal(&SealInput {
        current: ObservedInputs {
            repository_root: current("repositoryRoot")?,
            head_commit: Some(head_commit.to_owned()),
            repository_graph_hash,
            semantic_model_hash: current("semanticModelHash")?,
            analysis_input_hash: current("analysisInputHash")?,
            working_diff_hash: Some(current("workingDiffHash")?),
            plane_a_index_snapshot_hash,
            store_schema_version,
            tool_version: current("toolVersion")?,
        },
        indexed,
    })
    .map_err(|error| format!("{error:?}"))?;
    Ok((seal, plane))
}

#[cfg(unix)]
pub(crate) fn prepare_observed_sql(
    root: &Path,
    observed: &Value,
    indexed: &IndexedInputs,
    tool_version: &str,
    model: Option<&semctx_index_publication::TargetSemanticRead>,
) -> Result<semctx_sql_index::PreparedIndex, Failure> {
    match model {
        Some(model) => semctx_sql_index::reconstruct_authored_clean_index(
            root,
            observed,
            &indexed.captured_at,
            tool_version,
            &model.normalized_model(),
        ),
        None => semctx_sql_index::prepare_index(root, observed, &indexed.captured_at, tool_version),
    }
}

pub(crate) fn authored_query_status(
    root: &Path,
    expected: &semctx_sql_index::PreparedIndex,
    git: &Value,
) -> Option<Value> {
    let (snapshot, indexed) = read_index(root).ok()?;
    let (seal, _) = assess_checkpointed_index(snapshot, indexed, expected, git).ok()?;
    status_report(seal).ok()
}

pub(crate) fn status_report(seal: Value) -> Result<Value, Failure> {
    let short_head = |key| -> Result<&str, Failure> {
        let head = seal[key].as_str().ok_or("expected observed head")?;
        Ok(if head.len() == 40 { &head[..12] } else { head })
    };
    let mut reasons = Vec::new();
    let mut explanation = Vec::new();
    for (current, recorded, reason, detail) in [
        (
            "repositoryRoot",
            "indexedRepositoryRoot",
            "REPOSITORY_ROOT_MISMATCH",
            format!(
                "the index was sealed for {}, this repository is {}",
                seal["indexedRepositoryRoot"]
                    .as_str()
                    .ok_or("missing indexed root")?,
                seal["repositoryRoot"]
                    .as_str()
                    .ok_or("missing current root")?
            ),
        ),
        (
            "headAtCapture",
            "indexedHeadCommit",
            "HEAD_MISMATCH",
            format!(
                "the index was sealed at {}, HEAD is now {}",
                short_head("indexedHeadCommit")?,
                short_head("headAtCapture")?
            ),
        ),
        (
            "repositoryGraphHash",
            "indexedRepositoryGraphHash",
            "REPOSITORY_GRAPH_MISMATCH",
            "the stored repository graph no longer hashes to the sealed graph".to_owned(),
        ),
        (
            "semanticModelHash",
            "indexedSemanticModelHash",
            "SEMANTIC_MODEL_MISMATCH",
            ".semctx/semantic changed since the index was sealed".to_owned(),
        ),
        (
            "analysisInputHash",
            "indexedAnalysisInputHash",
            "ANALYSIS_INPUT_MISMATCH",
            "the analyzed files or the analysis configuration changed since the index was sealed"
                .to_owned(),
        ),
        (
            "workingDiffHash",
            "indexedWorkingDiffHash",
            "WORKING_DIFF_MISMATCH",
            "the uncommitted changes differ from those present when the index was sealed"
                .to_owned(),
        ),
        (
            "storeSchemaVersion",
            "indexedStoreSchemaVersion",
            "STORE_SCHEMA_MISMATCH",
            format!(
                "the store schema is {}, the index was sealed under {}",
                seal["storeSchemaVersion"], seal["indexedStoreSchemaVersion"]
            ),
        ),
        (
            "toolVersion",
            "indexedToolVersion",
            "TOOL_VERSION_MISMATCH",
            format!(
                "the index was sealed by {}, this is {}",
                seal["indexedToolVersion"]
                    .as_str()
                    .ok_or("missing indexed tool version")?,
                seal["toolVersion"]
                    .as_str()
                    .ok_or("missing current tool version")?
            ),
        ),
    ] {
        if seal[current] != seal[recorded] {
            reasons.push(reason);
            explanation
                .push(json!({"reason":reason,"code":reason,"detail":detail,"remedy":REMEDY}));
        }
    }
    let fresh = reasons.is_empty();
    let dirty = fresh && seal["workingDiffHash"] != CLEAN_WORKING_DIFF;
    if dirty {
        let reason = "WORKING_TREE_DIRTY";
        reasons.push(reason);
        explanation.push(json!({
            "reason": reason, "code": reason,
            "detail": "the seal covers uncommitted changes; it is valid for this exact working tree only",
            "remedy": format!("commit or stash, then {REMEDY}"),
        }));
    }
    Ok(json!({
        "schemaVersion": 1, "kind": "control_freshness_status",
        "basis": "control_index_snapshot_v1", "verdict": if dirty { "DIRTY_KNOWN" } else if fresh { "FRESH" } else { "STALE" },
        "canRunHighRiskControl": fresh, "reasons": reasons, "freshnessSeal": seal,
        "explanation": explanation
    }))
}

pub(crate) fn optional_baseline(root: &Path) -> Result<Option<Vec<u8>>, Failure> {
    let path = root.join(".semctx/verification-state.json");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(metadata) if metadata.is_file() && metadata.len() < 4096 => Ok(Some(fs::read(path)?)),
        _ => Err("unsupported verification baseline file".into()),
    }
}

pub(crate) fn valid_baseline(bytes: &[u8]) -> Result<Value, Failure> {
    let state: Value = serde_json::from_slice(bytes)?;
    if state["version"] != 3
        || !matches!(state["verdict"].as_str(), Some("PASS" | "WARN" | "BLOCK"))
        || !state["recordedAt"]
            .as_str()
            .is_some_and(canonical_recorded_time)
        || !state["headCommit"]
            .as_str()
            .is_some_and(|value| (40..=64).contains(&value.len()) && lowercase_hex(value))
        || [
            "analyzedSourceHash",
            "workingStateHash",
            "contentStateHash",
            "repositoryStateHash",
            "indexStateHash",
            "headTreeHash",
        ]
        .into_iter()
        .any(|key| !valid_digest(&state[key]))
    {
        return Err("unsupported verification baseline".into());
    }
    Ok(state)
}

pub(crate) fn valid_digest(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .is_some_and(|value| value.len() == 64 && lowercase_hex(value))
}

pub(crate) fn check_baseline(baseline: Option<&[u8]>, current: &Value) -> Result<(), Failure> {
    let Some(baseline) = baseline else {
        return Ok(());
    };
    let state = valid_baseline(baseline)?;
    if ["contentStateHash", "repositoryStateHash"]
        .into_iter()
        .any(|key| state[key] != current[key])
    {
        return Err("stale verification baseline".into());
    }
    Ok(())
}

pub(crate) fn lowercase_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_seal() -> Value {
        json!({
            "repositoryRoot": "/repo",
            "indexedRepositoryRoot": "/repo",
            "headAtCapture": "0123456789abcdef0123456789abcdef01234567",
            "indexedHeadCommit": "0123456789abcdef0123456789abcdef01234567",
            "repositoryGraphHash": "sha256:graph",
            "indexedRepositoryGraphHash": "sha256:graph",
            "semanticModelHash": "sha256:model",
            "indexedSemanticModelHash": "sha256:model",
            "analysisInputHash": "sha256:input",
            "indexedAnalysisInputHash": "sha256:input",
            "workingDiffHash": CLEAN_WORKING_DIFF,
            "indexedWorkingDiffHash": CLEAN_WORKING_DIFF,
            "storeSchemaVersion": 2,
            "indexedStoreSchemaVersion": 2,
            "toolVersion": "semctx@0.1.0",
            "indexedToolVersion": "semctx@0.1.0",
        })
    }

    #[test]
    fn status_report_characterizes_fresh_dirty_and_stale_seals() {
        let fresh = status_report(sample_seal()).unwrap();
        assert_eq!(fresh["verdict"], "FRESH");
        assert_eq!(fresh["canRunHighRiskControl"], true);
        assert_eq!(fresh["reasons"], json!([]));

        let mut dirty_seal = sample_seal();
        dirty_seal["workingDiffHash"] = json!("sha256:dirty");
        dirty_seal["indexedWorkingDiffHash"] = json!("sha256:dirty");
        let dirty = status_report(dirty_seal).unwrap();
        assert_eq!(dirty["verdict"], "DIRTY_KNOWN");
        assert_eq!(dirty["canRunHighRiskControl"], true);
        assert_eq!(dirty["reasons"], json!(["WORKING_TREE_DIRTY"]));

        let mut stale_seal = sample_seal();
        stale_seal["headAtCapture"] = json!("fedcba9876543210fedcba9876543210fedcba98");
        let stale = status_report(stale_seal).unwrap();
        assert_eq!(stale["verdict"], "STALE");
        assert_eq!(stale["canRunHighRiskControl"], false);
        assert_eq!(stale["reasons"], json!(["HEAD_MISMATCH"]));
        assert!(
            stale["explanation"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("0123456789ab")
        );
    }

    #[test]
    fn baseline_validation_and_digest_checks() {
        let digest = format!("sha256:{}", "a".repeat(64));
        assert!(valid_digest(&json!(digest)));
        assert!(!valid_digest(&json!(format!("sha256:{}", "A".repeat(64)))));
        assert!(!valid_digest(&json!("sha256:short")));
        assert!(lowercase_hex("0123456789abcdef"));
        assert!(!lowercase_hex("0123456789ABCDEF"));

        let baseline = json!({
            "version": 3,
            "verdict": "PASS",
            "recordedAt": "2026-01-02T03:04:05.678Z",
            "headCommit": "0".repeat(40),
            "analyzedSourceHash": digest,
            "workingStateHash": digest,
            "contentStateHash": digest,
            "repositoryStateHash": digest,
            "indexStateHash": digest,
            "headTreeHash": digest,
        });
        let bytes = serde_json::to_vec(&baseline).unwrap();
        assert!(valid_baseline(&bytes).is_ok());
        assert!(check_baseline(Some(&bytes), &baseline).is_ok());

        let mut drifted = baseline.clone();
        drifted["contentStateHash"] = json!(format!("sha256:{}", "b".repeat(64)));
        assert!(check_baseline(Some(&bytes), &drifted).is_err());

        let temp = tempfile::tempdir().unwrap();
        assert_eq!(optional_baseline(temp.path()).unwrap(), None);
    }
}
