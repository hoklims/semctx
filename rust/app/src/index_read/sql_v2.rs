use crate::index_record::{recording_input, validate_sql_v2_generation};
use semctx_index_snapshot::read_immutable_checkpointed_index;
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_sql_index::{capture_sql_v2_first, prepare_index};
use semctx_verification_state_native::{
    capture_baseline, capture_recordable_git_observation, verification_state_bytes,
};
use serde_json::Value;
use std::path::Path;

use super::{Failure, canonical_recorded_time, parse_meta, status_report};

pub(crate) struct Assessment {
    pub(super) status: Value,
    pub(super) plane: Value,
    pub(crate) report: Value,
}

pub(crate) fn assess(root: &Path, version: &str) -> Result<Assessment, Failure> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let root = anchor.root_path();
    let baseline = capture_baseline(root)?;
    let git = capture_recordable_git_observation(root)?;
    let capture = capture_sql_v2_first(root)?;
    if !git.1.is_empty() || capture["sqlV2Head"] != git.0["headCommit"] {
        return Err("unsupported recorded SQL v2 observation".into());
    }
    let (metadata, raw) = read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
    let recorded_at = metadata
        .get("indexed_at")
        .filter(|text| canonical_recorded_time(text))
        .ok_or("unsupported SQL v2 index time")?;
    let expected = prepare_index(root, &capture, recorded_at, version)?;
    let rows = validate_sql_v2_generation(&metadata, raw, &expected)?;
    let report =
        semctx_verify_diff::compute_globs_v2_clean_diff(&git.1, &rows, &capture["config"])?;
    if report["verdict"] != "PASS"
        || verification_state_bytes(&recording_input(
            &git.0,
            &git.0,
            &git.0,
            &report,
            recorded_at,
        ))? != baseline.bytes()
    {
        return Err("unsupported SQL v2 verification baseline".into());
    }
    let plane = parse_meta(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .map(String::as_str),
    )?;
    if capture_recordable_git_observation(root)? != git || capture_sql_v2_first(root)? != capture {
        return Err("SQL v2 source or verification baseline changed during capture".into());
    }
    baseline.revalidate(root)?;
    let final_index = prepare_index(root, &capture, recorded_at, version)?;
    if final_index.seal != expected.seal || final_index.metadata != expected.metadata {
        return Err("SQL v2 semantic or evidence inputs changed during capture".into());
    }
    anchor.current_workspace()?;
    let (metadata, raw) = read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
    validate_sql_v2_generation(&metadata, raw, &expected)?;
    baseline.revalidate(root)?;
    anchor.current_workspace()?;
    Ok(Assessment {
        status: status_report(expected.seal)?,
        plane,
        report,
    })
}
