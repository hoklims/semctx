use crate::{
    control_explain_cli::{bounded, control_error, refuse},
    index_read,
    mcp_dispatch::control_trace,
    readiness,
};
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["control", "trace", rest @ ..] = args.positionals() else {
        return None;
    };
    if !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "root" | "json" | "direction" | "to" | "max-depth" | "max-results"
            )
        })
    {
        return None;
    }
    let Some(source) = rest.first().filter(|source| !source.is_empty()) else {
        return Some(refuse("usage: semctx control trace <qualified-id>", None));
    };
    let mut request = json!({"sourceId": source});
    if !control_trace::valid_arguments(&request) {
        return Some(refuse(
            "trace id must be qualified as repo:<id> or semantic:<id>",
            Some(&json!({"sourceId": source})),
        ));
    }
    let direction = args.flag_string("direction").unwrap_or("lift");
    if !matches!(direction, "lift" | "lower") {
        return Some(refuse(
            "--direction must be 'lift' or 'lower'",
            Some(&json!({"value": direction})),
        ));
    }
    request["direction"] = json!(direction);
    for (flag, field, minimum, maximum) in [
        ("to", "targetLevel", 0, 6),
        ("max-depth", "maxDepth", 0, 100),
        ("max-results", "maxResults", 1, 10_000),
    ] {
        match bounded(args.flag_string(flag), flag, minimum, maximum) {
            Ok(Some(number)) => request[field] = json!(number),
            Ok(None) => (),
            Err(code) => return Some(code),
        }
    }

    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    if !readiness::ordinary_path(&root) {
        return None;
    }
    let observed_root =
        semctx_index_publication::canonical_repository_path(&root).unwrap_or_else(|_| root.clone());
    let report = control_trace::report(&observed_root, &request)?;
    if report["readinessError"] == "CONTROL_INPUTS_UNSAFE" {
        if let Some(details) = report.get("readinessDetails") {
            return Some(stale_control_inputs(details));
        }
        return unsafe_inputs(&observed_root);
    }
    if let Some(error) = report["readinessError"].as_str() {
        return preflight_refusal(&root, error);
    }
    let output = if args.flag_bool("json") {
        canonical_json(&report).ok()?
    } else {
        let target = report["targetLevel"].as_u64()?;
        let count = report["paths"].as_array()?.len();
        let truncated = if report["budget"]["truncated"].as_bool()? {
            " (truncated)"
        } else {
            ""
        };
        format!("{direction} {source} -> L{target}: {count} path(s){truncated}")
    };
    println!("{output}");
    Some(0)
}

fn preflight_refusal(root: &Path, error: &str) -> Option<i32> {
    let path = root.to_str()?;
    let location = match error {
        "CONFIG_NOT_FOUND" => "repository is not initialized/prepared",
        "REPO_NOT_INDEXED" => "repository index is absent",
        _ => return None,
    };
    Some(control_error(
        error,
        &format!(
            "{location} at {path}; run MCP semctx_setup (confirm:true) or 'semctx setup' first"
        ),
        Some(&json!({"root": path})),
        1,
    ))
}

fn stale_control_inputs(details: &Value) -> i32 {
    let verdict = details["verdict"].as_str().unwrap_or("unsafe");
    control_error(
        "CONTROL_INPUTS_UNSAFE",
        &format!("control inputs are {verdict}; run 'semctx index' before traversal"),
        Some(details),
        3,
    )
}

fn unsafe_inputs(root: &Path) -> Option<i32> {
    let status = index_read::mcp_status(root)?;
    if status["verdict"] == "UNSEALED"
        && status["reasons"] == json!(["SEMANTIC_LIFECYCLE_INVALID"])
        && status["explanation"][0]["code"] == "EVIDENCE_BASELINE_STALE"
    {
        let details = json!({
            "diagnostics": [], "duplicateIds": [],
            "lifecycleFindings": [{
                "code": "EVIDENCE_BASELINE_STALE",
                "severity": "error",
                "message": status["explanation"][0]["detail"].as_str()?,
                "subjectIds": [],
            }],
            "freshnessReasons": status["reasons"],
        });
        return Some(control_error(
            "CONFIG_INVALID",
            "semantic model cannot be projected into Plane C",
            Some(&details),
            1,
        ));
    }
    if status["verdict"] == "STALE" && status["reasons"] == json!(["HEAD_MISMATCH"]) {
        return Some(stale_control_inputs(
            &json!({"verdict": status["verdict"], "reasons": status["reasons"]}),
        ));
    }
    None
}
