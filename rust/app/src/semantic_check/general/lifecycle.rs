use semantic_dsl_native::parse_semantic_source;
use serde_json::{Value, json};
use std::path::Path;

use super::{Failure, Model, failure, reason_rank, string, values};

fn finding(code: &str, severity: &str, message: impl AsRef<str>, subjects: Vec<Value>) -> Value {
    json!({"code":code,"severity":severity,"message":message.as_ref(),"subjectIds":subjects})
}

fn active(change: &Value) -> bool {
    matches!(
        string(change, "lifecycle"),
        "active" | "partial" | "blocked" | "stale"
    )
}

fn content(item: &Value) -> Result<Value, Failure> {
    let mut item = item.clone();
    crate::semantic_slice::indexing::normalize_item(&mut item)
        .map_err(|error| failure("CONFIG_INVALID", error))?;
    if let Some(item) = item.as_object_mut() {
        item.shift_remove("sourceRefs");
    }
    Ok(item)
}

fn selected_findings(model: &Model, pointer: &Value) -> Result<Vec<Value>, Failure> {
    let id = string(pointer, "id");
    let selected = model.changes.iter().find(|change| change["id"] == id);
    let mut findings = Vec::new();
    match selected {
        None => findings.push(finding(
            "ACTIVE_CHANGE_POINTER_INVALID",
            "error",
            format!("The active-change pointer selects an unknown contract: {id}."),
            vec![json!(id)],
        )),
        Some(selected) if matches!(string(selected, "lifecycle"), "verified" | "superseded") => {
            findings.push(finding(
                "ACTIVE_CHANGE_OBSOLETE",
                "error",
                format!(
                    "The active-change pointer still selects closed history: {id} [{}].",
                    string(selected, "lifecycle")
                ),
                vec![json!(id)],
            ));
        }
        Some(selected) if content(pointer)? != content(selected)? => {
            findings.push(finding("ACTIVE_CHANGE_POINTER_MISMATCH", "error",
                format!("The active-change pointer no longer matches the selected versioned contract: {id}."), vec![json!(id)]));
        }
        Some(_) => (),
    }
    for change in model
        .changes
        .iter()
        .filter(|change| active(change) && change["id"] != id)
    {
        let id = string(change, "id");
        findings.push(finding(
            "ACTIVE_CHANGE_OBSOLETE",
            "error",
            format!("The non-terminal contract {id} is not the selected active change."),
            vec![json!(id)],
        ));
    }
    Ok(findings)
}

pub(super) fn inspect(
    root: &Path,
    model: &Model,
    active_source: Option<&str>,
    baseline: &Baseline,
) -> Result<Vec<Value>, Failure> {
    let mut findings = match active_source {
        None => {
            let active: Vec<_> = model
                .changes
                .iter()
                .filter(|change| active(change))
                .map(|change| change["id"].clone())
                .collect();
            if active.is_empty() {
                Vec::new()
            } else {
                vec![finding(
                    "ACTIVE_CHANGE_POINTER_MISSING",
                    "warning",
                    "One or more non-terminal change contracts exist without an active working pointer.",
                    active,
                )]
            }
        }
        Some(source) => {
            let parsed = parse_semantic_source(source, "working/active-change.sem");
            let changes: Vec<_> = values(&parsed["model"], "changes").collect();
            if values(&parsed, "diagnostics").any(|diagnostic| diagnostic["severity"] == "error")
                || values(&parsed["model"], "nodes").next().is_some()
                || changes.len() != 1
            {
                vec![finding(
                    "ACTIVE_CHANGE_POINTER_INVALID",
                    "error",
                    "The active-change pointer is malformed and cannot select a contract.",
                    Vec::new(),
                )]
            } else {
                selected_findings(model, changes[0])?
            }
        }
    };
    if let Some(baseline) = baseline_finding(root, baseline) {
        findings.push(baseline);
    }
    findings.sort_by(|left, right| {
        reason_rank(string(left, "code"))
            .cmp(&reason_rank(string(right, "code")))
            .then_with(|| {
                crate::semantic_check::compare_semantic_text(&subjects(left), &subjects(right))
            })
    });
    Ok(findings)
}

type Baseline = Result<Option<Vec<u8>>, String>;

pub(super) fn capture_baseline(root: &Path) -> Baseline {
    crate::semantic_slice::source_tree::workspace_artifact(root, "verification-state.json")
        .map_err(|error| error.to_string())
}

fn baseline_status(root: &Path, baseline: &Baseline) -> &'static str {
    let bytes = match baseline {
        Ok(None) => return "missing",
        Ok(Some(bytes)) => bytes,
        Err(_) => return "invalid",
    };
    let Ok(baseline) = serde_json::from_slice::<Value>(bytes) else {
        return "invalid";
    };
    if !crate::semantic_slice::indexing::valid_baseline(&baseline) {
        return "invalid";
    }
    if crate::semantic_slice::indexing::baseline_version(&baseline) != Some(3) {
        return "superseded";
    }
    let Ok(current) = semctx_verification_state_native::capture_verification_git_state(root) else {
        return "invalid";
    };
    if current["contentStateHash"] == baseline["contentStateHash"]
        && current["repositoryStateHash"] == baseline["repositoryStateHash"]
    {
        "valid"
    } else {
        "stale"
    }
}

fn baseline_finding(root: &Path, baseline: &Baseline) -> Option<Value> {
    let (code, severity, message) = match baseline_status(root, baseline) {
        "invalid" => (
            "EVIDENCE_BASELINE_INVALID",
            "error",
            "The recorded verification baseline is malformed or cannot be compared to the repository.",
        ),
        "stale" => (
            "EVIDENCE_BASELINE_STALE",
            "error",
            "The recorded verification baseline does not match the current analyzed content state. Run semctx index --record to rebuild, verify and record current evidence.",
        ),
        "superseded" => (
            "EVIDENCE_BASELINE_SUPERSEDED",
            "warning",
            "The recorded verification baseline uses a schema this build no longer reads; re-record it with semctx verify diff --record.",
        ),
        _ => return None,
    };
    Some(finding(code, severity, message, Vec::new()))
}

fn subjects(finding: &Value) -> String {
    values(finding, "subjectIds")
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\0")
}
