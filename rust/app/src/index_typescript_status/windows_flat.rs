use std::path::{Path, PathBuf};

use semctx_cli_args::{FlagValue, ParsedArgs};
use semctx_index_snapshot::read_held_immutable_index;
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_legacy_ts_observe::windows_v8_publication::matches_physical_flat_test_profile;
use semctx_verification_state_native::{capture_baseline, verification_state_bytes};
use serde_json::{Value, json};

use super::{
    Failure, canonical_recorded_time, clean_git, expect, flat_checkpoint, verification_time,
};
use crate::anchored_local_read::windows::HeldRegular;
use crate::index_read::{health_exit_code, legacy_typescript_index_health};
use crate::index_record::recording_input;
use crate::index_typescript_first::{
    PublicationObservation, flat_windows::prove_recorded, prepare,
};

const WORKSPACE: &[&str] = &[".semctx"];
const CONFIG: &str = "config.json";
const DATABASE: &str = "semctx.db";
const STATE: &str = "verification-state.json";

pub(super) fn run(args: &ParsedArgs<'_>, health: bool) -> Option<(String, Option<String>, i32)> {
    run_report(
        args,
        if health {
            Report::Health
        } else {
            Report::Status
        },
    )
}

pub(crate) fn verify(args: &ParsedArgs<'_>) -> Option<(String, Option<String>, i32)> {
    run_report(args, Report::Verification)
}

enum Report {
    Status,
    Health,
    Verification,
}

fn run_report(args: &ParsedArgs<'_>, report: Report) -> Option<(String, Option<String>, i32)> {
    if !args.flag_bool("json")
        || !args.duplicate_flags().is_empty()
        || !args.flags().iter().all(|(name, value)| match *name {
            "json" => *value == FlagValue::Present,
            "root" => value
                .as_str()
                .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
            _ => false,
        })
    {
        return None;
    }
    let raw = Path::new(args.flag_string("root").unwrap_or("."));
    let anchor = FirstIndexWorkspace::from_root(raw).ok()?;
    let root = admitted_root(&anchor)?;
    Some(match read(&root, |retained| render(retained, report)) {
        Ok((output, exit)) => (output, None, exit),
        Err(_) => (
            String::new(),
            Some(crate::NATIVE_PREVIEW_SCOPE_REFUSAL.to_owned()),
            2,
        ),
    })
}

fn admitted_root(anchor: &FirstIndexWorkspace) -> Option<PathBuf> {
    let root = semctx_index_publication::canonical_repository_path(anchor.root_path()).ok()?;
    matches_physical_flat_test_profile(&root)
        .ok()?
        .then_some(root)
}

pub(crate) fn mcp_status(root: &Path) -> Option<Value> {
    mcp_read(root, |report| Ok(report.status))
}

pub(crate) fn mcp_index_health(root: &Path) -> Option<Value> {
    mcp_read(root, |report| health(&report))
}

fn mcp_read(
    root: &Path,
    project: impl FnOnce(flat_checkpoint::Report) -> Result<Value, Failure>,
) -> Option<Value> {
    let anchor = FirstIndexWorkspace::from_root(root).ok()?;
    let root = admitted_root(&anchor)?;
    read(&root, project).ok()
}

struct RecordedWorkspace {
    config: HeldRegular,
    database: HeldRegular,
    baseline: HeldRegular,
}

impl RecordedWorkspace {
    fn open(root: &Path) -> Result<Self, Failure> {
        let open = |name| HeldRegular::open(root, WORKSPACE, name).map_err(refused_input);
        let held = Self {
            config: open(CONFIG)?,
            database: open(DATABASE)?,
            baseline: open(STATE)?,
        };
        held.revalidate(root)?;
        Ok(held)
    }

    fn revalidate(&self, root: &Path) -> Result<(), Failure> {
        for (name, held) in [
            (CONFIG, &self.config),
            (DATABASE, &self.database),
            (STATE, &self.baseline),
        ] {
            held.revalidate(root, WORKSPACE, name)
                .map_err(refused_input)?;
        }
        let mut names = root
            .join(".semctx")
            .read_dir()?
            .take(4)
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        names.sort();
        expect(
            names == [CONFIG, DATABASE, STATE],
            "unsupported recorded Windows TypeScript workspace entries",
        )
    }
}

fn refused_input(error: crate::anchored_local_read::windows::Refusal) -> std::io::Error {
    std::io::Error::other(format!(
        "unsupported retained TypeScript checkpoint input: {error:?}"
    ))
}

fn read<T>(
    root: &Path,
    project: impl FnOnce(flat_checkpoint::Report) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let workspace = RecordedWorkspace::open(root)?;
    let baseline = capture_baseline(root)?;
    let (metadata, raw) = read_held_immutable_index(root, read_checkpointed_generation)?;
    let at = metadata
        .get("indexed_at")
        .cloned()
        .ok_or("missing TypeScript checkpoint time")?;
    let prior: Value = serde_json::from_slice(baseline.bytes())?;
    expect(
        canonical_recorded_time(&at)
            && at <= verification_time()?
            && prior["recordedAt"].as_str() == Some(at.as_str())
            && prior["verdict"] == "PASS",
        "unsupported Windows TypeScript first-record baseline",
    )?;
    let git = clean_git(root)?;
    let head = git.0["headCommit"]
        .as_str()
        .ok_or("missing TypeScript HEAD")?;
    expect(
        verification_state_bytes(&recording_input(
            &git.0,
            &git.0,
            &git.0,
            &json!({"verdict":"PASS"}),
            &at,
        ))? == baseline.bytes(),
        "the stored TypeScript baseline differs from the clean Git state",
    )?;
    workspace.revalidate(root)?;
    let retained = prove_recorded(root, &at)?;
    expect(
        retained.head() == head,
        "retained TypeScript checkout differs",
    )?;
    let version = super::tool_version().ok_or("missing TypeScript tool version")?;
    let prepared = prepare(
        root,
        PublicationObservation::windows_first_record(retained.observation()),
        &at,
        &version,
        head,
        &git.1,
        &git.2,
    )?;
    let rows = flat_checkpoint::require_generation(&prepared, metadata, raw)?;
    let report = flat_checkpoint::authenticate(
        &prepared,
        rows,
        retained.config(),
        &git.0,
        &at,
        baseline.bytes(),
    )?;
    let output = project(report)?;
    expect(
        clean_git(root)? == git,
        "TypeScript Git coordinates changed before report",
    )?;
    let (metadata, raw) = read_held_immutable_index(root, read_checkpointed_generation)?;
    flat_checkpoint::require_generation(&prepared, metadata, raw)?;
    retained.revalidate_local()?;
    expect(
        semctx_index_publication::observe_empty_model(root)
            .is_ok_and(|hash| prepared.seal["semanticModelHash"] == hash),
        "TypeScript semantic inputs changed after index readback",
    )?;
    baseline.revalidate(root)?;
    workspace.revalidate(root)?;
    Ok(output)
}

fn health(report: &flat_checkpoint::Report) -> Result<Value, Failure> {
    let projected = legacy_typescript_index_health(&report.status, &report.disk.plane)?;
    expect(
        projected["freshness"]["canRunHighRiskControl"] == true,
        "expected authenticated TypeScript checkpoint health",
    )?;
    Ok(projected)
}

fn render(report: flat_checkpoint::Report, projection: Report) -> Result<(String, i32), Failure> {
    Ok(match projection {
        Report::Health => {
            let projected = health(&report)?;
            (
                serde_json::to_string_pretty(&projected)?,
                health_exit_code(&projected)
                    .ok_or("missing TypeScript checkpoint coverage status")?,
            )
        }
        Report::Status => (semctx_canonical::canonical_json(&report.status)?, 0),
        Report::Verification => (
            serde_json::to_string_pretty(&report.verification.report)?,
            0,
        ),
    })
}
