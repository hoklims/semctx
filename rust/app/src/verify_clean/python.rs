use std::path::Path;

use semctx_verify_diff::{compute_verified_python_diff, legacy_changed_files};
use serde_json::{Value, json};

use super::{Format, Outcome, range, render_github, render_text};
use crate::index_read;

pub(super) fn verify(
    root: &Path,
    source: Option<(&str, &str)>,
    format: Format,
    fail_on: &str,
) -> Option<Outcome> {
    let version = index_read::tool_version()?;
    let before = index_read::observe_python_index(root, &version).ok()?;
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
    render(report, computed.impacted_nodes, format, fail_on, None)
}

fn compute(
    root: &Path,
    before: &index_read::PythonIndexObservation,
    patch: &[u8],
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let status = &before.status;
    if status["verdict"] != "FRESH" || status["canRunHighRiskControl"] != true {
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
    Ok(compute_verified_python_diff(
        patch,
        &before.rows,
        &before.config,
        &co_changes,
    )?)
}

fn render(
    report: Value,
    impacted_nodes: usize,
    format: Format,
    fail_on: &str,
    recorded_line: Option<String>,
) -> Option<Outcome> {
    let (stdout, stderr) = match format {
        Format::Json => (serde_json::to_string_pretty(&report).ok()?, None),
        Format::Github => (render_github(&report)?, None),
        Format::Text => render_text(&report, impacted_nodes, index_read::color_enabled())?,
    };
    Some(Outcome::Report {
        stdout,
        stderr,
        recorded_line,
        exit: if report["verdict"] == "WARN" && fail_on == "warn" {
            3
        } else {
            0
        },
    })
}

#[cfg(feature = "python-index-first-record-preview")]
struct PreparedRecord {
    verification: semctx_verify_diff::LegacyVerification,
    input: String,
}

#[cfg(feature = "python-index-first-record-preview")]
pub(crate) fn record_current(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    recovered_seal: Option<&Value>,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn std::error::Error>> {
    let prepared = prepare_record(anchor, before, recovered_seal, None)?;
    publish_prepared(anchor, &prepared.input)?;
    Ok(prepared.verification)
}

#[cfg(feature = "python-index-first-record-preview")]
fn publish_prepared(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    input: &str,
) -> std::io::Result<()> {
    semctx_verification_state_native::publish_first_in_workspace(anchor.current_workspace()?, input)
}

#[cfg(feature = "python-index-first-record-preview")]
fn prepare_record(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    recovered_seal: Option<&Value>,
    incumbent: Option<&semctx_verification_state_native::PriorBaseline>,
) -> Result<PreparedRecord, Box<dyn std::error::Error>> {
    use semctx_verification_state_native::{
        capture_recordable_git_observation, fingerprint_verification_source,
    };

    let root = anchor.root_path();
    if !before.1.is_empty() {
        return Err("first Python evidence requires a clean working tree".into());
    }
    let version = index_read::tool_version().ok_or("missing application version")?;
    let indexed = index_read::observe_python_index(root, &version)?;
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
    if indexed != index_read::observe_python_index(root, &version)? {
        return Err("the verified Python rows, registry or semantic inputs changed".into());
    }
    let after = capture_recordable_git_observation(root)?;
    if before != &after {
        return Err("the analyzed Python source changed before recording".into());
    }
    indexed.inputs.revalidate_local(root)?;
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

#[cfg(feature = "python-index-first-record-preview")]
pub(super) fn record_direct(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    display_root: &Path,
    format: Format,
    fail_on: &str,
) -> Option<Outcome> {
    let root = anchor.root_path();
    let before = semctx_verification_state_native::capture_recordable_git_observation(root).ok()?;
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

fn verify_partial_scope(health: &Value, paths: &[String]) -> Option<()> {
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
