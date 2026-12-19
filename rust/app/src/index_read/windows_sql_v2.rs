use std::io;
use std::path::Path;

use semctx_index_write::FirstIndexWorkspace;
use semctx_sql_index::{capture_sql_v2_first, prepare_index, project_sql_v2_config};
use semctx_verification_state_native::{
    capture_baseline, capture_clean_git_state, verification_state_bytes,
};
use serde_json::Value;

use crate::anchored_local_read::windows::{HeldRegular, Refusal, read_bounded};
use crate::index_record::windows_sql_v2::PublishedFirst;
use crate::index_v2_shared::{
    recording_input, require_sql_journals_absent, validate_sql_v2_generation,
};

use super::baseline::{Failure, status_report};
use super::terminal::render_status;
use crate::index_v2_shared::canonical_recorded_time;

const WORKSPACE: &[&str] = &[".semctx"];
const CONFIG: &str = "config.json";
const BASELINE: &str = "verification-state.json";

type Rendered = (String, Option<String>, i32);

pub(super) fn assess(requested_root: &Path, version: &str) -> Result<Option<Rendered>, Failure> {
    if requested_root != Path::new(".") && !requested_root.is_absolute() {
        return Ok(None);
    }
    let anchor = match FirstIndexWorkspace::from_root(requested_root) {
        Ok(anchor) => anchor,
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => return Err(error.into()),
        Err(_) => return Ok(None),
    };
    let root = anchor.root_path();
    let Ok(Some(config)) = read_bounded(root, WORKSPACE, CONFIG, 1024 * 1024) else {
        return Ok(None);
    };
    if !std::str::from_utf8(&config).is_ok_and(|config| project_sql_v2_config(root, config).is_ok())
    {
        return Ok(None);
    }
    let config_handle = HeldRegular::open(root, WORKSPACE, CONFIG).map_err(refusal)?;
    let baseline_handle = HeldRegular::open(root, WORKSPACE, BASELINE).map_err(refusal)?;
    let baseline = capture_baseline(root)?;
    require_absent_model(root)?;
    require_sql_journals_absent(root)?;
    let capture = capture_sql_v2_first(root)?;
    if capture["sqlV2RawConfig"].as_str().map(str::as_bytes) != Some(config.as_slice()) {
        return Err("SQL v2 configuration changed before observation".into());
    }
    let held = PublishedFirst::hold(root, &capture)?;
    let excluded = hold_excluded(root, &capture)?;
    let git = capture_clean_git_state(root)?;
    if capture["sqlV2Head"] != git["headCommit"] {
        return Err("unsupported recorded SQL v2 observation".into());
    }
    let (metadata, raw) = held.readback(root)?;
    let recorded_at = metadata
        .get("indexed_at")
        .filter(|text| canonical_recorded_time(text))
        .ok_or("unsupported SQL v2 index time")?;
    let prepared = prepare_index(root, &capture, recorded_at, version)?;
    let rows = validate_sql_v2_generation(&metadata, raw, &prepared)?;
    let report = semctx_verify_diff::compute_globs_v2_clean_diff(&[], &rows, &capture["config"])?;
    if report["verdict"] != "PASS"
        || verification_state_bytes(&recording_input(&git, &git, &git, &report, recorded_at))?
            != baseline.bytes()
    {
        return Err("unsupported SQL v2 verification baseline".into());
    }
    let status = status_report(prepared.seal.clone())?;
    if status["verdict"] != "FRESH" || status["canRunHighRiskControl"] != true {
        return Err("unsupported recorded SQL v2 freshness".into());
    }
    let output = render_status(&status, true).ok_or("cannot render SQL v2 freshness")?;
    if capture_sql_v2_first(root)? != capture || capture_clean_git_state(root)? != git {
        return Err("SQL v2 source or Git state changed during read".into());
    }
    let (metadata, raw) = held.readback(root)?;
    validate_sql_v2_generation(&metadata, raw, &prepared)?;
    config_handle
        .revalidate(root, WORKSPACE, CONFIG)
        .map_err(refusal)?;
    baseline_handle
        .revalidate(root, WORKSPACE, BASELINE)
        .map_err(refusal)?;
    baseline.revalidate(root)?;
    for (parts, handle) in &excluded {
        let (name, directories) = relative_parts(parts)?;
        handle
            .revalidate(root, directories, name)
            .map_err(refusal)?;
    }
    held.revalidate_local(root, &capture, &prepared)?;
    require_absent_model(root)?;
    require_sql_journals_absent(root)?;
    Ok(Some(output))
}

fn hold_excluded<'a>(
    root: &Path,
    captured: &'a Value,
) -> Result<Vec<(Vec<&'a str>, HeldRegular)>, Failure> {
    captured["candidates"]
        .as_array()
        .ok_or("missing SQL v2 discovery inventory")?
        .iter()
        .filter(|candidate| candidate["selectionDecision"] == "excluded")
        .map(|candidate| {
            let path = candidate["relPath"]
                .as_str()
                .ok_or("missing excluded SQL v2 path")?;
            let parts = path.split('/').collect::<Vec<_>>();
            let (name, directories) = relative_parts(&parts)?;
            let held = HeldRegular::open(root, directories, name).map_err(refusal)?;
            Ok((parts, held))
        })
        .collect()
}

fn relative_parts<'a>(parts: &'a [&str]) -> Result<(&'a str, &'a [&'a str]), Failure> {
    parts
        .split_last()
        .map(|(name, directories)| (*name, directories))
        .ok_or_else(|| "missing SQL v2 path".into())
}

fn require_absent_model(root: &Path) -> io::Result<()> {
    for name in ["semantic", "working"] {
        match root.join(".semctx").join(name).symlink_metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
            Ok(_) => return Err(io::Error::other("expected no authored SQL v2 model")),
        }
    }
    Ok(())
}

fn refusal(error: Refusal) -> io::Error {
    io::Error::other(format!("Windows SQL v2 status input refused: {error:?}"))
}
