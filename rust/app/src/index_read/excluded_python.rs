use crate::anchored_local_read::same_snapshot;
use crate::index_v2_shared::{recording_input, validate_sql_v2_generation, verify_worktree};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
use semctx_index_publication::EmptySemanticRead;
use semctx_index_snapshot::read_immutable_checkpointed_index;
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_sql_index::{capture_legacy_excluded_python_edit, prepare_index};
use semctx_verification_state_native::{
    capture_baseline, capture_recordable_git_observation, verification_state_bytes,
};
use serde_json::Value;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::BorrowedFd;
use std::path::Path;

use super::baseline::{Failure, parse_meta, status_report};
use crate::index_v2_shared::canonical_recorded_time;

pub(crate) struct Assessment {
    pub(super) status: Value,
    pub(super) plane: Value,
    pub(crate) report: Value,
    pub(crate) impacted_nodes: usize,
}

pub(crate) fn assess(root: &Path, version: &str) -> Result<Assessment, Failure> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let root = anchor.root_path();
    let baseline = capture_baseline(root)?;
    let semantic = EmptySemanticRead::observe_at(anchor.current_workspace()?)
        .map_err(|_| "unsupported excluded Python semantic inputs")?;
    let git = capture_recordable_git_observation(root)?;
    let capture = capture_legacy_excluded_python_edit(root)?;
    let (metadata, raw) = read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
    let recorded_at = metadata
        .get("indexed_at")
        .filter(|text| canonical_recorded_time(text))
        .ok_or("unsupported excluded Python edit index time")?;
    let expected = prepare_index(root, &capture, recorded_at, version)?;
    if expected.seal["indexedHeadCommit"] != git.0["headCommit"] {
        return Err("excluded Python edit and index refer to different commits".into());
    }
    let rows = validate_sql_v2_generation(&metadata, raw, &expected)?;
    let verification = verify_worktree(root, &git, &capture, &rows)?;
    let report = verification.report;
    if report["verdict"] != "PASS"
        || verification_state_bytes(&recording_input(
            &git.0,
            &git.0,
            &git.0,
            &report,
            recorded_at,
        ))? != baseline.bytes()
    {
        return Err("unsupported excluded Python edit verification baseline".into());
    }
    let plane = parse_meta(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .map(String::as_str),
    )?;
    let rechecked = prepare_index(root, &capture, recorded_at, version)?;
    if rechecked.seal != expected.seal
        || rechecked.metadata != expected.metadata
        || capture_recordable_git_observation(root)? != git
        || capture_legacy_excluded_python_edit(root)? != capture
    {
        return Err("excluded Python edit inputs changed during capture".into());
    }
    baseline.revalidate(root)?;
    let workspace = anchor.current_workspace()?;
    if capture["legacyExcludedPythonRawConfig"]
        .as_str()
        .map(str::as_bytes)
        != Some(read_config_at(workspace)?.as_slice())
        || !semantic.still_matches_at(workspace)
    {
        return Err("excluded Python config or semantic inputs changed during capture".into());
    }
    let (metadata, raw) = read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
    validate_sql_v2_generation(&metadata, raw, &expected)?;
    baseline.revalidate(root)?;
    anchor.current_workspace()?;
    let status = status_report(expected.seal)?;
    if status["verdict"] != "DIRTY_KNOWN" {
        return Err("expected a bound excluded Python edit".into());
    }
    Ok(Assessment {
        status,
        plane,
        report,
        impacted_nodes: verification.impacted_nodes,
    })
}

fn read_config_at(workspace: BorrowedFd<'_>) -> io::Result<Vec<u8>> {
    const LIMIT: u64 = 1024 * 1024;
    let name = "config.json";
    let changed = || io::Error::other("expected stable ordinary excluded Python config");
    let before = statat(workspace, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile {
        return Err(changed());
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(openat(workspace, name, flags, Mode::empty())?);
    if !same_snapshot(&before, &fstat(&file)?) {
        return Err(changed());
    }
    let mut bytes = Vec::new();
    (&file).take(LIMIT + 1).read_to_end(&mut bytes)?;
    let held = fstat(&file)?;
    let named = statat(workspace, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if bytes.len() as u64 > LIMIT
        || bytes.len() as i64 != before.st_size
        || !same_snapshot(&before, &held)
        || !same_snapshot(&before, &named)
    {
        return Err(changed());
    }
    Ok(bytes)
}
