use super::{emit_error, print_json, resolve_root};
use crate::semantic_slice::{ObservedModel, Scope};
use semctx_cli_args::ParsedArgs;
use serde_json::{Value, json};

pub(super) fn run_semantic(args: &ParsedArgs<'_>) -> Option<i32> {
    match args.positionals().get(1).copied() {
        Some("init" | "format" | "handoff") => None,
        Some("slice") => Some(run_semantic_slice(args)),
        Some("inspect") => Some(run_semantic_inspect(args)),
        Some("check") => Some(run_semantic_check(args)),
        None => {
            println!(
                "Usage: semctx semantic <init|check|inspect|format|slice|handoff|resume> [options]"
            );
            Some(0)
        }
        Some(other) => {
            eprintln!("ERROR [INVALID_TASK_INPUT] unknown 'semantic' subcommand: {other}");
            Some(2)
        }
    }
}

fn run_semantic_slice(args: &ParsedArgs<'_>) -> i32 {
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return emit_error("INVALID_TASK_INPUT", error),
    };
    let observed = match ObservedModel::read(&root) {
        Ok(model) => model,
        Err(error) => return emit_error("SEMANTIC_MODEL_INVALID", format!("{error:?}")),
    };
    let scope = Scope {
        change: args.flag_string("change"),
        symbol: args.flag_string("symbol"),
        claim: args.flag_string("claim"),
        limit: args
            .flag_string("limit")
            .and_then(|value| value.parse::<u64>().ok()),
    };
    let mut node_list: Vec<&Value> = observed.model.nodes.values().collect();
    if let Some(limit) = scope.limit {
        node_list.truncate(limit as usize);
    }
    let changes: Vec<&Value> = observed
        .model
        .changes
        .values()
        .filter(|c| scope.change.is_none_or(|id| c["id"].as_str() == Some(id)))
        .collect();
    let payload = json!({
        "schemaVersion": 1,
        "scope": {
            "change": scope.change,
            "symbol": scope.symbol,
            "claim": scope.claim,
            "limit": scope.limit,
        },
        "changes": changes,
        "nodes": node_list,
    });
    if args.flag_bool("json") || args.flag_string("format") == Some("json") {
        return print_json(&payload);
    }
    println!(
        "Semantic slice ({} change(s), {} node(s))",
        changes.len(),
        node_list.len()
    );
    for change in &changes {
        println!(
            "  change {} [{}]: {}",
            change["id"].as_str().unwrap_or(""),
            change["lifecycle"].as_str().unwrap_or(""),
            change["statement"].as_str().unwrap_or("")
        );
    }
    for node in &node_list {
        println!(
            "  {} {}: {}",
            node["kind"].as_str().unwrap_or(""),
            node["id"].as_str().unwrap_or(""),
            node["statement"].as_str().unwrap_or("")
        );
    }
    0
}

fn run_semantic_inspect(args: &ParsedArgs<'_>) -> i32 {
    let Some(id) = args.positionals().get(2).copied() else {
        return emit_error("INVALID_TASK_INPUT", "usage: semctx semantic inspect <id>");
    };
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return emit_error("INVALID_TASK_INPUT", error),
    };
    let Some(report) = crate::semantic_inspect::mcp_report(&root, id) else {
        return emit_error("STORE_ERROR", "unable to inspect semantic node");
    };
    if let Some(code) = report["readinessError"].as_str() {
        return emit_error(code, format!("semantic inspect failed: {code}"));
    }
    if args.flag_bool("json") {
        return print_json(&report);
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&report).unwrap_or_default()
    );
    0
}

fn run_semantic_check(args: &ParsedArgs<'_>) -> i32 {
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return emit_error("INVALID_TASK_INPUT", error),
    };
    match ObservedModel::read(&root) {
        Ok(observed) => {
            if args.flag_bool("json") {
                return print_json(&json!({
                    "ok": true,
                    "nodes": observed.model.nodes.len(),
                    "changes": observed.model.changes.len(),
                    "diagnostics": [],
                }));
            }
            println!(
                "OK semantic model valid ({} node(s), {} change(s))",
                observed.model.nodes.len(),
                observed.model.changes.len()
            );
            0
        }
        Err(error) => {
            let msg = format!("{error:?}");
            if args.flag_bool("json") {
                let _ = print_json(&json!({ "ok": false, "error": msg }));
            } else {
                eprintln!("ERROR [SEMANTIC_MODEL_INVALID] {msg}");
            }
            1
        }
    }
}

pub(super) fn run_impact(_args: &ParsedArgs<'_>) -> Option<i32> {
    // Fail-closed: impact diff must emit a canonical ChangeImpactReportSchema,
    // never a relabeled verify-diff report.
    None
}
