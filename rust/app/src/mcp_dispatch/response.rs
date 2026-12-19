use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use semctx_mcp_root::RootError;
use semctx_mcp_stdio::Cancellation;
use serde_json::{Value, json};

pub(crate) const PREFLIGHT_DEFAULT_MS: u64 = 15_000;
pub(crate) const INDEX_HEALTH_RESULT_MAX_BYTES: usize = 255 * 1024;
pub(crate) const MCP_RESULT_MAX_BYTES: usize = 8 * 1024 * 1024;

pub(crate) fn canonical_control_result(report: Value) -> Value {
    let Ok(text) = semctx_canonical::canonical_json(&report) else {
        return internal_error();
    };
    let Ok(canonical) = serde_json::from_str(&text) else {
        return internal_error();
    };
    let result = successful_result(canonical, text);
    if result.to_string().len() > MCP_RESULT_MAX_BYTES {
        return response_too_large();
    }
    result
}

pub(crate) fn bounded_report(
    operation: &str,
    root: &Path,
    request: &Value,
    budget: u64,
    cap: usize,
    cancellation: &Cancellation,
) -> io::Result<Value> {
    let reconcile = operation == "preview_control_reconcile_diff";
    let diagnostic = (reconcile && std::env::var_os("SEMCTX_MCP_RECONCILE_DIAGNOSTIC").is_some())
        .then(Instant::now);
    let executable = std::env::current_exe()?;
    let mut command = Command::new(executable);
    command
        .args(["--semctx-mcp-native-worker", operation])
        .arg(root);
    let payload = request.to_string();
    let timeout = Duration::from_millis(budget);
    let stream_request = reconcile
        || (matches!(operation, "preview_change_verify" | "preview_verify_change")
            && request["gitDiff"].is_string());
    let output = if stream_request {
        if payload.len() > semctx_mcp_stdio::MAX_MESSAGE_BYTES {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        command.arg("--request-stdin");
        semctx_git_observation::command_output_with_request_cancellable(
            &mut command,
            timeout,
            cap,
            payload.into_bytes(),
            || cancellation.is_cancelled(),
        )
    } else {
        command.arg(payload);
        semctx_git_observation::command_output_with_start_ack_cancellable(
            &mut command,
            timeout,
            cap,
            || cancellation.is_cancelled(),
        )
    };
    if let (Some(started), Err(error)) = (diagnostic, &output) {
        eprintln!(
            "semctx MCP reconcile capture failed: kind={:?} elapsed_ms={} budget_ms={budget}",
            error.kind(),
            started.elapsed().as_millis()
        );
    }
    let output = output?;
    if !output.status.success() || !output.stderr.is_empty() {
        if let Some(started) = diagnostic {
            eprintln!(
                "semctx MCP reconcile worker failed: exit={:?} stderr_bytes={} elapsed_ms={}",
                output.status.code(),
                output.stderr.len(),
                started.elapsed().as_millis()
            );
        }
        return Err(io::Error::other("native preflight failed"));
    }
    let report = serde_json::from_slice::<Value>(&output.stdout);
    if let Some(started) = diagnostic {
        eprintln!(
            "semctx MCP reconcile worker reply: json={} stdout_bytes={} elapsed_ms={}",
            report.is_ok(),
            output.stdout.len(),
            started.elapsed().as_millis()
        );
    }
    Ok(report?)
}

pub(crate) fn ordinary_result(report: Value) -> Value {
    if report.is_null() {
        return internal_error();
    }
    let Ok(text) = serde_json::to_string_pretty(&report) else {
        return error_result(
            "INVALID_OUTPUT",
            "Tool output did not match its public contract",
        );
    };
    let result = successful_result(report, text);
    if result.to_string().len() > MCP_RESULT_MAX_BYTES {
        return response_too_large();
    }
    result
}

pub(crate) fn health_result(report: Value) -> Value {
    let text = if report["status"] == "timeout" {
        format!(
            "Index health: TIMEOUT after {} ms (budget {} ms); binding, freshness and coverage are unknown. Retry with a larger budgetMs or run {}.",
            report["budget"]["elapsedMs"],
            report["budget"]["budgetMs"],
            report["remedy"].as_str().unwrap_or_default()
        )
    } else {
        let (Some(status), Some(binding), Some(freshness), Some(coverage)) = (
            report["status"].as_str(),
            report["binding"]["status"].as_str(),
            report["freshness"]["verdict"].as_str(),
            report["coverage"]["status"].as_str(),
        ) else {
            return internal_error();
        };
        format!(
            "Index health: {status}; binding {binding}; freshness {freshness}; coverage {coverage} ({}/{} analyzed). Read structuredContent for the V2 summary and any requested detail page.",
            report["coverage"]["analyzed"], report["coverage"]["candidates"]
        )
    };
    let result = successful_result(report, text);
    if result.to_string().len() > INDEX_HEALTH_RESULT_MAX_BYTES {
        return health_error(Some("INDEX_HEALTH_RESPONSE_TOO_LARGE"));
    }
    result
}

pub(crate) fn successful_result(report: Value, text: String) -> Value {
    json!({
        "content": [{"type":"text","text":text}],
        "structuredContent": report
    })
}

pub(crate) fn status_timeout(budget: u64, elapsed: u128) -> Value {
    let reason = "STATUS_BUDGET_EXCEEDED";
    json!({
        "schemaVersion": 1,
        "kind": "control_freshness_status",
        "basis": "control_index_snapshot_v1",
        "verdict": "TIMEOUT",
        "canRunHighRiskControl": false,
        "reasons": [reason],
        "freshnessSeal": null,
        "budget": {"budgetMs": budget, "elapsedMs": elapsed},
        "explanation": [{
            "reason": reason,
            "code": reason,
            "detail": format!("the freshness preflight did not finish within {budget} ms and was stopped; nothing was observed, so nothing is fresh"),
            "remedy": "semctx status --json"
        }]
    })
}

pub(crate) fn health_timeout(budget: u64, elapsed: u128) -> Value {
    json!({
        "schemaVersion": 2,
        "kind":"index_health",
        "status":"timeout",
        "reason":"HEALTH_BUDGET_EXCEEDED",
        "budget":{"budgetMs": budget, "elapsedMs": elapsed},
        "detail": format!("index health did not finish within {budget} ms and was stopped; binding, freshness and coverage are unknown"),
        "remedy":"semctx index-health --summary --json"
    })
}

pub(crate) fn health_error(code: Option<&str>) -> Value {
    match code {
        Some("INVALID_TASK_INPUT") => error_result("INVALID_TASK_INPUT", "Tool input is invalid"),
        Some("INDEX_HEALTH_CURSOR_INVALID") => error_result(
            "INDEX_HEALTH_CURSOR_INVALID",
            "Index health cursor is invalid for this section; restart pagination without a cursor",
        ),
        Some("INDEX_HEALTH_CURSOR_STALE") => error_result(
            "INDEX_HEALTH_CURSOR_STALE",
            "Index health changed; restart pagination without a cursor",
        ),
        Some("INDEX_HEALTH_RESPONSE_TOO_LARGE") => error_result(
            "INDEX_HEALTH_RESPONSE_TOO_LARGE",
            "Index health summary or detail entry exceeds the response byte limit; use CLI index-health --json for the full report",
        ),
        _ => internal_error(),
    }
}

pub(crate) fn response_too_large() -> Value {
    error_result(
        "RESPONSE_TOO_LARGE",
        "Tool result exceeds the MCP response byte limit; narrow the request or use the equivalent CLI command",
    )
}

pub(crate) fn internal_error() -> Value {
    error_result("INTERNAL_ERROR", "The tool could not complete the request")
}

pub(crate) fn invalid_arguments() -> Value {
    error_result("INVALID_ARGUMENTS", "Tool arguments are invalid")
}

pub(crate) fn root_error(error: RootError) -> Value {
    let message = match error {
        RootError::Invalid => "repository root must be absolute",
        RootError::Unavailable => "repository root does not exist or is not accessible",
        RootError::Mismatch => "repository root does not match the server-bound root",
    };
    error_result(error.code(), message)
}

pub(crate) fn error_result(code: &str, message: &str) -> Value {
    json!({
        "content": [{"type":"text","text":json!({"code":code,"error":message}).to_string()}],
        "isError": true
    })
}
