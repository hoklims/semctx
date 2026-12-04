use std::path::Path;

use semctx_verify_diff::{compute_verified_python_diff, legacy_changed_files};
use serde_json::{Value, json};

use super::range;
use super::{Format, Outcome, render_github_source, render_text_source};
use crate::index_read;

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
pub(super) fn verify_recorded_workspace(args: &semctx_cli_args::ParsedArgs<'_>) -> Outcome {
    if !args.duplicate_flags().is_empty()
        || !args.flag_bool("python-workspace-preview")
        || !args.flag_bool("json")
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "json" | "root" | "python-workspace-preview"))
    {
        return Outcome::WorkspaceRefused("expected read-only verify diff --json");
    }
    let anchor = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => {
            semctx_index_write::FirstIndexWorkspace::from_root(Path::new(root))
        }
        None if !args.flags().iter().any(|(name, _)| *name == "root") => {
            semctx_index_write::FirstIndexWorkspace::from_current_dir()
        }
        _ => return Outcome::WorkspaceRefused("invalid Python workspace root"),
    };
    (|| {
        let anchor = anchor.ok()?;
        let version = index_read::tool_version()?;
        let observed =
            index_read::observe_current_recorded_python_workspace_index(&anchor, &version).ok()?;
        render(
            observed.verification.report,
            observed.verification.impacted_nodes,
            Format::Json,
            "block",
            None,
            "working tree",
        )
    })()
    .unwrap_or(Outcome::WorkspaceRefused(
        "expected a current clean recorded Python workspace",
    ))
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(super) fn verify_windows_profiled_workspace(
    args: &semctx_cli_args::ParsedArgs<'_>,
) -> Option<Outcome> {
    if args.positionals() != ["verify", "diff"]
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, value)| {
            *name != "root" && (*name != "json" || *value != semctx_cli_args::FlagValue::Present)
        })
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if args.flags().iter().all(|(name, _)| *name != "root") => Path::new("."),
        _ => return None,
    };
    let anchor = crate::index_python::profiled_workspace_anchor(root)?;
    let version = index_read::tool_version()?;
    let observed =
        index_read::observe_windows_python_workspace_for_verification(&anchor, &version).ok()?;
    let format = if args.flag_bool("json") {
        Format::Json
    } else {
        Format::Text
    };
    render(
        observed.verification.report,
        observed.verification.impacted_nodes,
        format,
        "block",
        None,
        "working tree",
    )
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(super) fn verify_profiled_workspace(args: &semctx_cli_args::ParsedArgs<'_>) -> Option<Outcome> {
    if args.positionals() != ["verify", "diff"]
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, value)| {
            *name != "root"
                && (!matches!(*name, "json" | "record")
                    || *value != semctx_cli_args::FlagValue::Present)
        })
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if args.flags().iter().all(|(name, _)| *name != "root") => Path::new("."),
        _ => return None,
    };
    let version = index_read::tool_version()?;
    let format = if args.flag_bool("json") {
        Format::Json
    } else {
        Format::Text
    };
    semctx_python_extract::with_workspace_extraction_reuse(|| {
        if args.flag_bool("record") {
            let anchor = crate::index_python::profiled_workspace_anchor(root)?;
            return record_profiled_workspace(&anchor, &version, args.flag_bool("json"), || Ok(()));
        }
        let observed = index_read::observe_ordinary_python_workspace_index(root, &version).ok()?;
        render(
            observed.verification.report,
            observed.verification.impacted_nodes,
            format,
            "block",
            None,
            "working tree",
        )
    })
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn record_profiled_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    version: &str,
    as_json: bool,
    before_final_check: impl FnOnce() -> std::io::Result<()>,
) -> Option<Outcome> {
    use index_read::observe_profiled_python_workspace_generation;
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
    use semctx_verification_state_native::{capture_baseline, replace_baseline_if};
    let root = anchor.root_path();
    let prior = capture_baseline(root).ok()?;
    let database = openat(
        anchor.current_workspace().ok()?,
        "semctx.db",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let database_stat = fstat(&database).ok()?;
    if FileType::from_raw_mode(database_stat.st_mode) != FileType::RegularFile {
        return None;
    }
    let stamp = |stat: &rustix::fs::Stat| {
        (
            stat.st_dev,
            stat.st_ino,
            stat.st_size,
            stat.st_mtime,
            stat.st_mtime_nsec,
            stat.st_ctime,
            stat.st_ctime_nsec,
        )
    };
    let observe = || -> Result<_, Box<dyn std::error::Error>> {
        let observation = observe_profiled_python_workspace_generation(anchor, version, &prior)
            .or_else(|_| {
                crate::index_python::observe_stale_python_workspace(anchor, version, &prior)
            })
            .map(|(workspace, git)| {
                (
                    workspace.verification,
                    git,
                    (workspace.status, workspace.plane),
                )
            })?;
        let current = statat(
            anchor.current_workspace()?,
            "semctx.db",
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        if stamp(&current) != stamp(&database_stat)
            || stamp(&fstat(&database)?) != stamp(&database_stat)
        {
            return Err("Python workspace database changed while recording verification".into());
        }
        Ok(observation)
    };
    let (verification, git, binding) = observe().ok()?;
    let recorded_at = time::OffsetDateTime::now_utc()
        .format(super::ISO_MILLISECONDS)
        .ok()?;
    let input = json!({
        "before": git, "after": git, "analyzedSourceHash": git["analyzedSourceHash"],
        "verdict": verification.report["verdict"], "recordedAt": recorded_at,
    });
    let format = if as_json { Format::Json } else { Format::Text };
    let recorded_line = matches!(format, Format::Text).then(|| {
        index_read::paint(
            &format!(
                "recorded verification state -> {}",
                root.join(".semctx/verification-state.json").display()
            ),
            2,
            index_read::color_enabled(),
        )
    });
    let outcome = render(
        verification.report.clone(),
        verification.impacted_nodes,
        format,
        "block",
        recorded_line,
        "working tree",
    )?;
    let result = replace_baseline_if(root, &prior, &input.to_string(), || {
        before_final_check()?;
        let (after, after_git, after_binding) =
            observe().map_err(|error| std::io::Error::other(error.to_string()))?;
        if after_git != git
            || after_binding != binding
            || after.report != verification.report
            || after.impacted_nodes != verification.impacted_nodes
        {
            return Err(std::io::Error::other(
                "Python workspace changed while recording verification",
            ));
        }
        anchor.current_workspace()?;
        Ok(())
    });
    match result {
        Err(error) => Some(Outcome::WriteFailed(error)),
        Ok(()) => Some(outcome),
    }
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
pub(super) fn verify_current_recorded(
    root: &Path,
    format: Format,
    fail_on: &str,
) -> Option<Outcome> {
    let version = index_read::tool_version()?;
    let before = match index_read::observe_python_index(root, &version) {
        Ok(before) => before,
        Err(_) => {
            return verify_stale_recorded(
                root,
                &version,
                format,
                fail_on,
                crate::index_python::StalePythonSource::Unstaged,
            );
        }
    };
    before.baseline.as_ref()?;
    let computed = compute(root, &before, &[]).ok()?;
    if before != index_read::observe_python_index(root, &version).ok()? {
        return None;
    }
    render(
        computed.report,
        computed.impacted_nodes,
        format,
        fail_on,
        None,
        "working tree",
    )
}

#[cfg(all(
    windows,
    feature = "native-only",
    feature = "python-index-windows-first-record-proof"
))]
pub(super) fn verify_windows_dirty_recorded(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    format: Format,
    fail_on: &str,
) -> Option<Outcome> {
    let version = index_read::tool_version()?;
    let before = index_read::observe_windows_recorded_python_replacement(anchor, &version).ok()?;
    let computed = compute(
        anchor.root_path(),
        &before,
        before.inputs.replacement_patch()?,
    )
    .ok()?;
    if before != index_read::observe_windows_recorded_python_replacement(anchor, &version).ok()? {
        return None;
    }
    render(
        computed.report,
        computed.impacted_nodes,
        format,
        fail_on,
        None,
        "working tree",
    )
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
pub(super) fn verify_staged_recorded(
    root: &Path,
    format: Format,
    fail_on: &str,
) -> Option<Outcome> {
    let version = index_read::tool_version()?;
    verify_stale_recorded(
        root,
        &version,
        format,
        fail_on,
        crate::index_python::StalePythonSource::Staged,
    )
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
fn verify_stale_recorded(
    root: &Path,
    version: &str,
    format: Format,
    fail_on: &str,
    source: crate::index_python::StalePythonSource,
) -> Option<Outcome> {
    use crate::index_python::StalePythonSource;
    let stale = crate::index_python::verify_stale_clean_preimage(root, version, source).ok()?;
    let label = match source {
        StalePythonSource::Unstaged => "working tree",
        StalePythonSource::Staged => "staged changes",
    };
    render(
        stale.report,
        stale.impacted_nodes,
        format,
        fail_on,
        None,
        label,
    )
}

#[cfg(unix)]
pub(super) fn verify(
    root: &Path,
    source: Option<(&str, &str)>,
    staged: bool,
    format: Format,
    fail_on: &str,
) -> Option<Outcome> {
    let version = index_read::tool_version()?;
    if staged {
        #[cfg(feature = "python-index-first-record-preview")]
        if source.is_none() {
            return verify_replacement(root, &version, format, fail_on, true);
        }
        return None;
    }
    let before = match index_read::observe_python_index(root, &version) {
        Ok(before) => before,
        Err(_) => {
            #[cfg(feature = "python-index-first-record-preview")]
            if source.is_none() {
                return verify_replacement(root, &version, format, fail_on, false);
            }
            return None;
        }
    };
    let status = &before.status;
    if status["verdict"] != "FRESH" || status["canRunHighRiskControl"] != true {
        return None;
    }
    let head_commit = status["freshnessSeal"]["headAtCapture"].as_str()?;
    let plan = if let Some((base, head)) = source {
        range::require_local_history(root)?;
        match range::observe(root, base, head)? {
            Ok(plan) if plan.head == head_commit => Some(plan),
            Ok(_) => return None,
            Err(refusal) => return Some(refusal.outcome()),
        }
    } else {
        None
    };
    let patch = plan.as_ref().map_or(&[][..], |range| range.diff.as_slice());
    let computed = compute(root, &before, patch).ok()?;

    if let Some((base, head)) = source {
        range::require_local_history(root)?;
        if range::observe(root, base, head)?.ok() != plan {
            return None;
        }
    }
    if before != index_read::observe_python_index(root, &version).ok()? {
        return None;
    }

    let mut report = computed.report;
    if let (Some((base, head)), Some(plan)) = (source, plan) {
        report["base"] = json!(base);
        report["head"] = json!(head);
        report["mergeBase"] = json!(plan.merge_base);
        report["range"] = json!(format!("{}..{}", &plan.merge_base[..12], &plan.head[..12]));
    }
    render(
        report,
        computed.impacted_nodes,
        format,
        fail_on,
        None,
        "working tree",
    )
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
fn verify_replacement(
    root: &Path,
    version: &str,
    format: Format,
    fail_on: &str,
    staged: bool,
) -> Option<Outcome> {
    let before = index_read::observe_python_verification_replacements(root, version).ok()?;
    if staged && before.inputs.git["indexStateHash"] == before.inputs.git["headTreeHash"] {
        return None;
    }
    let patch = before.inputs.replacement_patch()?;
    let patch = if staged {
        before.inputs.staged_subset().unwrap_or(patch)
    } else {
        patch
    };
    let computed = compute(root, &before, patch).ok()?;
    if before != index_read::observe_python_verification_replacements(root, version).ok()? {
        return None;
    }
    render(
        computed.report,
        computed.impacted_nodes,
        format,
        fail_on,
        None,
        if staged {
            "staged changes"
        } else {
            "working tree"
        },
    )
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn provided_python_report(root: &Path, patch_digest: &str) -> Option<Value> {
    use sha2::{Digest, Sha256};

    let version = index_read::tool_version()?;
    let before = index_read::observe_python_recovery_replacements(root, &version).ok()?;
    let patch = before.inputs.replacement_patch()?;
    if before.status["verdict"] != "DIRTY_KNOWN"
        || before.status["canRunHighRiskControl"] != true
        || format!("{:x}", Sha256::digest(patch)) != patch_digest
    {
        return None;
    }
    let paths = legacy_changed_files(patch).ok()?;
    let health = index_read::index_health(&before.status, &before.plane).ok()?;
    verify_partial_scope(&health, &paths)?;
    let mut report = semctx_verify_diff::compute_verified_python_replacement(
        patch,
        &before.rows,
        &before.config,
        &[],
    )
    .ok()?
    .report;
    if report["verdict"] != "WARN"
        || before != index_read::observe_python_recovery_replacements(root, &version).ok()?
    {
        return None;
    }
    report["verdict"] = json!("BLOCK");
    report["head"] = json!("(provided)");
    report["unknowns"].as_array_mut()?.insert(0, json!(
        "No impact conclusion holds while the index binding is broken (SOURCE_IDENTITY_ABSENT). Re-run `semctx index`, then verify again."
    ));
    report["findings"].as_array_mut()?.insert(0, json!({
        "rule": "index_binding_stale",
        "tier": "strict",
        "severity": "block",
        "message": "impact was computed against an index bound to a different source state: SOURCE_IDENTITY_ABSENT",
        "nodeIds": [], "locations": []
    }));
    report["summary"]["blockCount"] = json!(1);
    Some(report)
}

fn compute(
    root: &Path,
    before: &index_read::PythonIndexObservation,
    patch: &[u8],
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let status = &before.status;
    if status["canRunHighRiskControl"] != true {
        return Err("Python index cannot authorize verification".into());
    }
    let head = status["freshnessSeal"]["headAtCapture"]
        .as_str()
        .ok_or("missing committed head")?;
    let paths = legacy_changed_files(patch)?;
    let health = index_read::index_health(status, &before.plane)?;
    verify_partial_scope(&health, &paths).ok_or("unsupported Python verification coverage")?;
    let co_changes =
        range::co_changes(root, &paths, head).ok_or("cannot observe change history")?;
    let report = match status["verdict"].as_str() {
        Some("FRESH") => {
            compute_verified_python_diff(patch, &before.rows, &before.config, &co_changes)
        }
        #[cfg(any(
            all(unix, feature = "python-index-first-record-preview"),
            all(
                windows,
                feature = "native-only",
                feature = "python-index-windows-first-record-proof"
            )
        ))]
        Some("DIRTY_KNOWN") if before.inputs.replacement_patch() == Some(patch) => {
            semctx_verify_diff::compute_verified_python_replacements(
                patch,
                &before.rows,
                &before.config,
                &co_changes,
            )
        }
        #[cfg(all(unix, feature = "python-index-first-record-preview"))]
        Some("DIRTY_KNOWN") if before.inputs.staged_subset() == Some(patch) => {
            let full = before
                .inputs
                .replacement_patch()
                .ok_or("missing retained Python patch")?;
            semctx_verify_diff::compute_verified_python_staged_subset(
                patch,
                full,
                &before.rows,
                &before.config,
                &co_changes,
            )
        }
        _ => return Err("Python index cannot authorize verification".into()),
    };
    Ok(report?)
}

fn render(
    report: Value,
    impacted_nodes: usize,
    format: Format,
    fail_on: &str,
    recorded_line: Option<String>,
    source: &str,
) -> Option<Outcome> {
    let (stdout, stderr) = match format {
        Format::Json => (serde_json::to_string_pretty(&report).ok()?, None),
        Format::Github => (render_github_source(&report, source)?, None),
        Format::Text => {
            render_text_source(&report, impacted_nodes, index_read::color_enabled(), source)?
        }
    };
    Some(Outcome::Report {
        stdout,
        stderr,
        recorded_line,
        exit: match (report["verdict"].as_str(), fail_on) {
            (Some("BLOCK"), "block" | "warn") | (Some("WARN"), "warn") => 3,
            _ => 0,
        },
    })
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
struct PreparedRecord {
    verification: semctx_verify_diff::LegacyVerification,
    input: String,
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
pub(crate) fn record_first(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    recovered_seal: &Value,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let prepared = prepare_record(anchor, before, Some(recovered_seal), None)?;
    publish_prepared(anchor, &prepared.input)?;
    Ok(prepared.verification)
}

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
pub(crate) fn record_first_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    recovered_seal: &Value,
    revalidate_staged: impl FnOnce(&Path) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    record_first_workspace_with(
        anchor,
        before,
        recovered_seal,
        revalidate_staged,
        || Ok(()),
        index_read::observe_python_workspace_index,
    )
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn record_first_workspace_with_docs_links(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    recovered_seal: &Value,
    links: &semctx_verification_state_native::CleanDocLinks,
    revalidate_staged: impl FnOnce(&Path) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    links.revalidate_names()?;
    record_first_workspace_with(
        anchor,
        before,
        recovered_seal,
        revalidate_staged,
        || Ok(links.revalidate_names()?),
        index_read::observe_python_workspace_index_with_docs_links,
    )
}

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
fn record_first_workspace_with(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    recovered_seal: &Value,
    revalidate_staged: impl FnOnce(&Path) -> Result<(), Box<dyn std::error::Error>>,
    revalidate_names: impl FnOnce() -> Result<(), Box<dyn std::error::Error>>,
    clean_observe: ObserveCleanPythonIndex,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let prepare = || prepare_record_with(anchor, before, Some(recovered_seal), None, clean_observe);
    let prepared = prepare()?;
    let validate = || {
        let revalidate = || -> Result<(), Box<dyn std::error::Error>> {
            revalidate_staged(anchor.root_path())?;
            let final_record = prepare()?;
            if final_record.input != prepared.input
                || final_record.verification.report != prepared.verification.report
            {
                return Err("Python workspace verification changed before recording".into());
            }
            #[cfg(unix)]
            anchor.current_workspace()?;
            revalidate_names()
        };
        revalidate().map_err(|error| std::io::Error::other(error.to_string()))
    };
    #[cfg(unix)]
    semctx_verification_state_native::publish_first_in_workspace_if(
        anchor.current_workspace()?,
        &prepared.input,
        validate,
    )?;
    #[cfg(windows)]
    semctx_verification_state_native::publish_first_if(
        anchor.root_path(),
        &prepared.input,
        |_| validate(),
    )?;
    Ok(prepared.verification)
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
pub(crate) fn replace_current_workspace_record(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
    prior_kind: crate::index_python::WorkspaceRebuildBaseline,
    revalidate_staged: impl FnOnce(&Path) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let prepare = || {
        if before.1.is_empty() {
            prepare_record_with(
                anchor,
                before,
                Some(seal),
                Some(prior),
                index_read::observe_python_workspace_index,
            )
        } else {
            prepare_prior_record_with(
                anchor,
                before,
                seal,
                prior,
                crate::index_python::reconstruct_workspace_replacement,
                prior_kind,
            )
        }
    };
    let prepared = prepare()?;
    semctx_verification_state_native::replace_baseline_if(
        anchor.root_path(),
        prior,
        &prepared.input,
        || {
            revalidate_staged(anchor.root_path())
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            let final_record =
                prepare().map_err(|error| std::io::Error::other(error.to_string()))?;
            if final_record.input != prepared.input
                || final_record.verification.report != prepared.verification.report
            {
                return Err(std::io::Error::other(
                    "Python workspace verification changed before recording",
                ));
            }
            anchor.current_workspace()?;
            Ok(())
        },
    )?;
    Ok(prepared.verification)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn replace_workspace_with_docs_links(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
    links: &semctx_verification_state_native::CleanDocLinks,
    revalidate_staged: impl FnOnce(&Path) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let root = anchor.root_path();
    let version = index_read::tool_version().ok_or("missing application version")?;
    let time = seal["indexedAt"]
        .as_str()
        .ok_or("missing linked workspace index time")?;
    let (expected, observed) =
        crate::index_python::reconstruct_workspace_with_docs_links(root, time, &version)?;
    if !before.1.is_empty()
        || &expected.seal != seal
        || &observed.git != links.git_state()
        || &before.0 != links.git_state()
    {
        return Err("unsupported rebuilt linked Python workspace generation".into());
    }
    let prepare = || {
        prepare_record_with(
            anchor,
            before,
            Some(seal),
            Some(prior),
            index_read::observe_python_workspace_index_with_docs_links,
        )
    };
    let prepared = prepare()?;
    semctx_verification_state_native::replace_baseline_if(root, prior, &prepared.input, || {
        let validate = || -> Result<(), Box<dyn std::error::Error>> {
            crate::index_python::check_workspace_generation_during(root, &expected, || {
                revalidate_staged(root)?;
                let final_record = prepare()?;
                if final_record.input != prepared.input
                    || final_record.verification.report != prepared.verification.report
                {
                    return Err(
                        "linked Python workspace verification changed before recording".into(),
                    );
                }
                anchor.current_workspace()?;
                links.revalidate_names()?;
                Ok(())
            })?;
            Ok(())
        };
        validate().map_err(|error| std::io::Error::other(error.to_string()))
    })?;
    Ok(prepared.verification)
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
pub(crate) fn require_current_record(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
) -> Result<(), Box<dyn std::error::Error>> {
    let prepared = prepare_record(anchor, before, Some(seal), Some(prior))?;
    if semctx_verification_state_native::verification_state_bytes(&prepared.input)? != prior.bytes()
    {
        return Err(
            "current Python verification state is not the canonical result for this index".into(),
        );
    }
    prior.revalidate(anchor.root_path())?;
    Ok(())
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) fn replace_clean_windows_python_workspace_record(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let root = anchor.root_path();
    let version = index_read::tool_version().ok_or("missing application version")?;
    let time = seal["indexedAt"].as_str().ok_or("missing index time")?;
    let prepare = || {
        index_read::observe_with_held_windows_python_database(root, || {
            let (expected, observed) =
                crate::index_python::reconstruct_workspace(root, time, &version)?;
            if &expected.seal != seal || observed.git != before.0 || !before.1.is_empty() {
                return Err("unsupported rebuilt Windows Python workspace generation".into());
            }
            crate::index_python::check_held_windows_workspace_generation(root, &expected)?;
            let prepared = prepare_record_with(
                anchor,
                before,
                Some(seal),
                Some(prior),
                index_read::observe_python_workspace_index,
            )?;
            observed.revalidate_local(root)?;
            prior.revalidate(root)?;
            Ok(prepared)
        })
    };
    let prepared = prepare()?;
    semctx_verification_state_native::replace_baseline_if(root, prior, &prepared.input, || {
        let final_record = prepare().map_err(|error| std::io::Error::other(error.to_string()))?;
        if final_record.input != prepared.input
            || final_record.verification.report != prepared.verification.report
        {
            return Err(std::io::Error::other(
                "Python workspace verification changed before recording",
            ));
        }
        Ok(())
    })?;
    Ok(prepared.verification)
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
pub(crate) fn replace_current_record(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
    before_final_observation: impl FnOnce() -> std::io::Result<()>,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let prepare = || {
        #[cfg(feature = "native-only")]
        if !before.1.is_empty() {
            return prepare_windows_transition(anchor, before, seal, prior);
        }
        prepare_record(anchor, before, Some(seal), Some(prior))
    };
    let prepared = prepare()?;
    semctx_verification_state_native::replace_baseline_if(
        anchor.root_path(),
        prior,
        &prepared.input,
        || {
            before_final_observation()?;
            let final_record =
                prepare().map_err(|error| std::io::Error::other(error.to_string()))?;
            if final_record.input != prepared.input
                || final_record.verification.report != prepared.verification.report
            {
                return Err(std::io::Error::other(
                    "Python verification changed before recording",
                ));
            }
            Ok(())
        },
    )?;
    Ok(prepared.verification)
}

#[cfg(all(
    windows,
    feature = "native-only",
    feature = "python-index-windows-first-record-proof"
))]
fn prepare_windows_transition(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
) -> Result<PreparedRecord, Box<dyn std::error::Error>> {
    let root = anchor.root_path();
    let version = index_read::tool_version().ok_or("missing application version")?;
    let (rows, config, health, observed) =
        index_read::observe_windows_python_transition(anchor, &version, before, seal, prior)?;
    let paths = legacy_changed_files(&before.1)?;
    verify_partial_scope(&health, &paths)
        .ok_or("unsupported rebuilt Python verification coverage")?;
    let head = before.0["headCommit"]
        .as_str()
        .ok_or("missing current HEAD")?;
    if !range::co_changes(root, &paths, head)
        .ok_or("cannot observe Python change history")?
        .is_empty()
    {
        return Err("unsupported Python change history".into());
    }
    let computation =
        semctx_verify_diff::compute_verified_python_replacement(&before.1, &rows, &config, &[])?;
    if computation.report["verdict"] != "WARN" {
        return Err("unexpected rebuilt Python verification verdict".into());
    }
    finish_record(root, before, Some(seal), computation, || {
        observed.revalidate(root)?;
        if index_read::observe_windows_python_transition(anchor, &version, before, seal, prior)?
            != (rows, config, health, observed)
        {
            return Err("rebuilt Python generation changed during transition".into());
        }
        Ok(())
    })
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn record_prior(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    recovered_seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let prepared = prepare_prior_record(anchor, before, recovered_seal, prior)?;
    anchor.current_workspace()?;
    semctx_verification_state_native::replace_baseline(anchor.root_path(), prior, &prepared.input)?;
    Ok(prepared.verification)
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
fn prepare_prior_record(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    rebuilt_seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
) -> Result<PreparedRecord, Box<dyn std::error::Error>> {
    let reconstruct = if before.1.is_empty() {
        crate::index_python::reconstruct
    } else {
        crate::index_python::reconstruct_recovery_replacements
    };
    prepare_prior_record_with(
        anchor,
        before,
        rebuilt_seal,
        prior,
        reconstruct,
        crate::index_python::WorkspaceRebuildBaseline::HistoricalPass,
    )
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
fn prepare_prior_record_with(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    rebuilt_seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
    reconstruct: crate::index_python::Reconstruct,
    prior_kind: crate::index_python::WorkspaceRebuildBaseline,
) -> Result<PreparedRecord, Box<dyn std::error::Error>> {
    use base64::Engine as _;
    use semctx_canonical::digest_canonical;
    let root = anchor.root_path();
    let version = index_read::tool_version().ok_or("missing application version")?;
    let time = rebuilt_seal["indexedAt"]
        .as_str()
        .ok_or("missing rebuilt index time")?;
    let (expected, observed) = reconstruct(root, time, &version)?;
    if observed.git != before.0
        || expected.seal != *rebuilt_seal
        || observed.replacement_patch().unwrap_or(&[]) != before.1
    {
        return Err("the Python inputs changed before recovery verification".into());
    }
    let check_lifecycle = || -> Result<String, Box<dyn std::error::Error>> {
        let baseline = semctx_verification_state_native::capture_baseline(root)?;
        if baseline.bytes() != prior.bytes() {
            return Err("prior Python verification baseline changed during recovery".into());
        }
        let state: Value = serde_json::from_slice(baseline.bytes())?;
        let status = match prior_kind {
            crate::index_python::WorkspaceRebuildBaseline::HistoricalPass => {
                if state["contentStateHash"] == before.0["contentStateHash"]
                    || state["repositoryStateHash"] == before.0["repositoryStateHash"]
                {
                    return Err("the scoped Python recovery baseline is not stale".into());
                }
                "stale"
            }
            #[cfg(feature = "python-workspace-unflagged-preview")]
            crate::index_python::WorkspaceRebuildBaseline::CurrentBlock => {
                let git = &before.0;
                let input = json!({
                    "before": git, "after": git, "analyzedSourceHash": git["analyzedSourceHash"],
                    "verdict": "BLOCK", "recordedAt": state["recordedAt"],
                });
                if before.1.is_empty()
                    || !observed.is_workspace()
                    || semctx_verification_state_native::verification_state_bytes(
                        &input.to_string(),
                    )? != baseline.bytes()
                {
                    return Err("the scoped Python recovery baseline is no longer the verified current BLOCK".into());
                }
                prior.revalidate(root)?;
                "valid"
            }
        };
        let semantic = semctx_index_publication::observe_empty_model(root)
            .map_err(|_| "unsupported semantic inputs")?;
        let bytes = base64::engine::general_purpose::STANDARD.encode(baseline.bytes());
        let baseline = digest_canonical(&json!({
            "kind": "verification_baseline_observation_v1", "status": status, "bytes": bytes
        }))?;
        let lifecycle = digest_canonical(&json!({
            "pointer": {"state": "missing", "diagnostics": []}, "baseline": baseline
        }))?;
        Ok(digest_canonical(
            &json!({"semanticModelHash": semantic, "lifecycleInputHash": lifecycle}),
        )?)
    };
    let lifecycle = check_lifecycle()?;
    let check_index = || {
        #[cfg(feature = "python-index-workspace-first-probe")]
        if observed.is_workspace() {
            return crate::index_python::check_workspace_generation(root, &expected);
        }
        crate::index_record::check_rebuilt_index(root, &expected)
    };
    let indexed = check_index()?;
    let config = observed.configuration()?;
    let computation = if before.1.is_empty() {
        compute_verified_python_diff(&before.1, &indexed, &config, &[])?
    } else {
        let paths = legacy_changed_files(&before.1)?;
        let health = index_read::rebuilt_python_replacement_health(root, &expected, &observed.git)?;
        verify_partial_scope(&health, &paths)
            .ok_or("unsupported rebuilt Python verification coverage")?;
        let head = before.0["headCommit"]
            .as_str()
            .ok_or("missing current HEAD")?;
        let co_changes =
            range::co_changes(root, &paths, head).ok_or("cannot observe change history")?;
        let compute = if observed.is_workspace() {
            semctx_verify_diff::compute_verified_python_workspace_replacement
        } else {
            semctx_verify_diff::compute_recovered_python_replacements
        };
        let computed = compute(&before.1, &indexed, &config, &co_changes)?;
        if computed.report["verdict"] != "WARN" {
            return Err("unexpected rebuilt Python verification verdict".into());
        }
        computed
    };
    observed.revalidate(root)?;
    finish_record(root, before, Some(rebuilt_seal), computation, || {
        observed.revalidate_local(root)?;
        if check_lifecycle()? != lifecycle || check_index()? != indexed {
            return Err(
                "the rebuilt Python index or stale lifecycle inputs changed during recovery".into(),
            );
        }
        Ok(())
    })
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
fn publish_prepared(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    input: &str,
) -> std::io::Result<()> {
    semctx_verification_state_native::publish_first_in_workspace(anchor.current_workspace()?, input)
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
fn publish_prepared(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    input: &str,
) -> std::io::Result<()> {
    semctx_verification_state_native::publish_first(anchor.root_path(), input)
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn prepare_record(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    recovered_seal: Option<&Value>,
    incumbent: Option<&semctx_verification_state_native::PriorBaseline>,
) -> Result<PreparedRecord, Box<dyn std::error::Error>> {
    prepare_record_with(
        anchor,
        before,
        recovered_seal,
        incumbent,
        index_read::observe_python_index,
    )
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
type ObserveCleanPythonIndex =
    fn(&Path, &str) -> Result<index_read::PythonIndexObservation, Box<dyn std::error::Error>>;

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn prepare_record_with(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    recovered_seal: Option<&Value>,
    incumbent: Option<&semctx_verification_state_native::PriorBaseline>,
    clean_observe: ObserveCleanPythonIndex,
) -> Result<PreparedRecord, Box<dyn std::error::Error>> {
    let root = anchor.root_path();
    #[cfg(unix)]
    let observe_index = if before.1.is_empty() {
        clean_observe
    } else if incumbent.is_some() && recovered_seal.is_none() {
        index_read::observe_python_verification_replacements
    } else {
        return Err("first Python evidence requires a clean working tree".into());
    };
    #[cfg(windows)]
    let observe_index = {
        if !before.1.is_empty() || incumbent.is_some() && recovered_seal.is_none() {
            return Err("first Python evidence requires a clean working tree".into());
        }
        clean_observe
    };
    let version = index_read::tool_version().ok_or("missing application version")?;
    let indexed = observe_index(root, &version)?;
    #[cfg(unix)]
    if indexed.inputs.replacement_patch().unwrap_or(&[]) != before.1
        || indexed.inputs.staged_subset().is_some()
    {
        return Err(
            "the Python source or freshly rebuilt index changed before verification".into(),
        );
    }
    if indexed.baseline.as_deref()
        != incumbent.map(semctx_verification_state_native::PriorBaseline::bytes)
        || indexed.inputs.git != before.0
        || recovered_seal.is_some_and(|seal| indexed.status["freshnessSeal"] != *seal)
    {
        return Err(
            "the Python source or freshly rebuilt index changed before verification".into(),
        );
    }

    let computation = compute(root, &indexed, &before.1)?;
    #[cfg(unix)]
    if semctx_verify_diff::legacy_modified_hunks(&before.1)?
        .values()
        .map(Vec::len)
        .sum::<usize>()
        > 1
    {
        let incumbent = indexed
            .baseline
            .as_deref()
            .ok_or("missing verified Python baseline")?;
        let baseline: Value = serde_json::from_slice(incumbent)?;
        if baseline["verdict"] != "WARN" || computation.report["verdict"] != "WARN" {
            return Err("expected a repeated Python WARN verdict".into());
        }
        let prior = json!({
            "before": before.0, "after": before.0, "analyzedSourceHash": before.0["analyzedSourceHash"],
            "verdict": computation.report["verdict"], "recordedAt": baseline["recordedAt"],
        });
        if semctx_verification_state_native::verification_state_bytes(&prior.to_string())?
            .as_slice()
            != incumbent
        {
            return Err("expected the canonical verified Python baseline".into());
        }
    }
    let validate = || {
        if indexed != observe_index(root, &version)? {
            return Err("the verified Python rows, registry or semantic inputs changed".into());
        }
        Ok(())
    };
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    if indexed.inputs.captures_docs_links() {
        let git = semctx_verification_state_native::capture_clean_doc_links(root)?;
        return finish_record_after(
            before,
            recovered_seal,
            computation,
            (git.git_state().clone(), Vec::new()),
            validate,
        );
    }
    finish_record(root, before, recovered_seal, computation, validate)
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn finish_record(
    root: &Path,
    before: &(Value, Vec<u8>),
    recovered_seal: Option<&Value>,
    computation: semctx_verify_diff::LegacyVerification,
    revalidate_local: impl FnOnce() -> Result<(), Box<dyn std::error::Error>>,
) -> Result<PreparedRecord, Box<dyn std::error::Error>> {
    #[cfg(all(windows, feature = "native-only"))]
    let after = if before.1.is_empty() {
        crate::index_python::capture_recovery_git(root)?
    } else {
        semctx_verification_state_native::capture_dirty_git_observation(root)?
    };
    #[cfg(not(all(windows, feature = "native-only")))]
    let after = crate::index_python::capture_recovery_git(root)?;
    finish_record_after(before, recovered_seal, computation, after, revalidate_local)
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn finish_record_after(
    before: &(Value, Vec<u8>),
    recovered_seal: Option<&Value>,
    computation: semctx_verify_diff::LegacyVerification,
    after: (Value, Vec<u8>),
    revalidate_local: impl FnOnce() -> Result<(), Box<dyn std::error::Error>>,
) -> Result<PreparedRecord, Box<dyn std::error::Error>> {
    use semctx_verification_state_native::fingerprint_verification_source;
    if before != &after {
        return Err("the analyzed Python source changed before recording".into());
    }
    revalidate_local()?;
    let head = before.0["headCommit"]
        .as_str()
        .ok_or("missing verified head")?;
    let source_hash = fingerprint_verification_source(head, &before.1);
    let time = match recovered_seal {
        Some(seal) => seal["indexedAt"]
            .as_str()
            .ok_or("missing index time")?
            .to_owned(),
        None => time::OffsetDateTime::now_utc().format(super::ISO_MILLISECONDS)?,
    };
    let input = json!({
        "before": before.0, "after": after.0, "analyzedSourceHash": source_hash,
        "verdict": computation.report["verdict"], "recordedAt": time,
    });
    Ok(PreparedRecord {
        verification: computation,
        input: input.to_string(),
    })
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(super) fn record_direct(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    display_root: &Path,
    format: Format,
    fail_on: &str,
) -> Option<Outcome> {
    let root = anchor.root_path();
    let before = crate::index_python::capture_recovery_git(root).ok()?;
    let incumbent = match semctx_verification_state_native::capture_baseline(root) {
        Ok(prior) => Some(prior),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Some(Outcome::WriteFailed(error)),
    };
    if std::fs::symlink_metadata(root.join(".semctx/semctx.db"))
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        let color = index_read::color_enabled();
        let label = index_read::paint("ERROR", 31, color);
        return Some(Outcome::Report {
            stdout: index_read::paint(&format!("{:#}", json!({"root": root})), 2, color),
            stderr: Some(format!(
                "{label} [REPO_NOT_INDEXED] repository index is absent at {}; run MCP semctx_setup (confirm:true) or 'semctx setup' first",
                root.display()
            )),
            recorded_line: None,
            exit: 1,
        });
    }
    let prepared = match prepare_record(anchor, &before, None, incumbent.as_ref()) {
        Ok(prepared) => prepared,
        Err(error) => {
            return Some(Outcome::WriteFailed(std::io::Error::other(
                error.to_string(),
            )));
        }
    };
    let recorded_line = if matches!(format, Format::Text) {
        let path = super::recorded_state_output_path(display_root)?;
        Some(index_read::paint(
            &format!("recorded verification state -> {}", path.display()),
            2,
            index_read::color_enabled(),
        ))
    } else {
        None
    };
    let outcome = render(
        prepared.verification.report,
        prepared.verification.impacted_nodes,
        format,
        fail_on,
        recorded_line,
        "working tree",
    )?;
    let publication = match incumbent {
        Some(prior) => anchor.current_workspace().and_then(|_| {
            semctx_verification_state_native::replace_baseline(root, &prior, &prepared.input)
        }),
        None => publish_prepared(anchor, &prepared.input),
    };
    Some(match publication {
        Ok(()) => outcome,
        Err(error) => Outcome::WriteFailed(error),
    })
}

pub(crate) fn verify_partial_scope(health: &Value, paths: &[String]) -> Option<()> {
    if health["binding"]["status"] != "valid"
        || health["freshness"]["canRunHighRiskControl"] != true
    {
        return None;
    }
    let candidates = health["candidates"].as_array()?;
    let decisions = health["evaluations"]["decisions"].as_array()?;
    for path in paths {
        let candidate = candidates
            .iter()
            .find(|candidate| candidate["path"] == *path)?;
        if candidate["selectionDecision"] != "selected"
            || candidate["analysisOutcome"] != "analyzed"
            || candidate["language"] != "python"
            || candidate["negativeEvidenceEligible"] != false
        {
            return None;
        }
        let scope = || {
            decisions
                .iter()
                .filter(|decision| decision["candidateIdentity"] == candidate["candidateIdentity"])
        };
        if scope().next().is_none()
            || !scope().all(|decision| {
                decision["decisionKind"] == "exact_subject"
                    && decision["gates"]["negativeCompleteness"] == "failed"
                    && [
                        "discoveryAndScope",
                        "bindingAndIntegrity",
                        "currentFreshness",
                        "capabilityMatch",
                        "taskRelativeAuthority",
                    ]
                    .into_iter()
                    .all(|key| decision["gates"][key] == "passed")
            })
        {
            return None;
        }
    }
    Some(())
}
