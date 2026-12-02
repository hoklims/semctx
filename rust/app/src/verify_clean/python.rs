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
    let paths = legacy_changed_files(patch).ok()?;
    let health = index_read::index_health(status, &before.plane).ok()?;
    verify_partial_scope(&health, &paths)?;
    let co_changes = range::co_changes(root, &paths, head_commit)?;
    let computed =
        compute_verified_python_diff(patch, &before.rows, &before.config, &co_changes).ok()?;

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
    let (stdout, stderr) = match format {
        Format::Json => (serde_json::to_string_pretty(&report).ok()?, None),
        Format::Github => (render_github(&report)?, None),
        Format::Text => render_text(
            &report,
            computed.impacted_nodes,
            index_read::color_enabled(),
        )?,
    };
    Some(Outcome::Report {
        stdout,
        stderr,
        recorded_line: None,
        exit: if report["verdict"] == "WARN" && fail_on == "warn" {
            3
        } else {
            0
        },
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
