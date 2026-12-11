use super::{emit_error, ensure_real_dir, now_iso, print_json, resolve_root, write_atomic_regular};
use crate::index_repository;
use crate::semantic_slice::{ObservedModel, Scope};
use semctx_cli_args::ParsedArgs;
use semctx_index_snapshot::{
    decode_markdown_relation_facts, decode_repository_facts, decode_sql_facts,
    read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn run_semantic(args: &ParsedArgs<'_>) -> Option<i32> {
    match args.positionals().get(1).copied() {
        Some("init" | "format") => None,
        Some("slice") => Some(run_semantic_slice(args)),
        Some("handoff") => Some(run_semantic_handoff(args)),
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

fn run_semantic_handoff(args: &ParsedArgs<'_>) -> i32 {
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return emit_error("INVALID_TASK_INPUT", error),
    };
    let note = args.flag_string("note").unwrap_or("");
    let observed = match ObservedModel::read(&root) {
        Ok(model) => model,
        Err(error) => return emit_error("SEMANTIC_MODEL_INVALID", format!("{error:?}")),
    };
    let active_change = observed
        .model
        .changes
        .values()
        .find(|c| c["lifecycle"] == "active")
        .and_then(|c| c["id"].as_str())
        .map(str::to_owned);
    let handoff = json!({
        "schemaVersion": 1,
        "createdAt": now_iso(),
        "note": note,
        "activeChange": active_change,
        "nodeCount": observed.model.nodes.len(),
        "changeCount": observed.model.changes.len(),
    });
    let working = root.join(".semctx/working");
    if let Err(error) = ensure_real_dir(&working) {
        return emit_error("IO_ERROR", error.to_string());
    }
    let path = working.join("handoff.json");
    let bytes = serde_json::to_vec_pretty(&handoff).unwrap_or_default();
    if let Err(error) = write_atomic_regular(&path, &bytes) {
        return emit_error("IO_ERROR", error.to_string());
    }
    if args.flag_bool("json") {
        return print_json(&handoff);
    }
    println!("OK wrote semantic handoff -> .semctx/working/handoff.json");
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

pub(super) fn run_impact(args: &ParsedArgs<'_>) -> Option<i32> {
    if args.positionals().get(1).copied() != Some("diff") {
        return None;
    }
    if args.flag_bool("staged")
        && (args.flag_string("base").is_some() || args.flag_string("output").is_some())
    {
        return None;
    }
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };
    let Ok(snapshot) = read_checkpointed_index_health_snapshot(&root) else {
        return None;
    };
    if decode_sql_facts(snapshot.clone()).is_ok()
        || decode_markdown_relation_facts(snapshot).is_ok()
    {
        return None;
    }
    let report = match index_repository::verify::verify_diff_for_command(
        &root,
        args.flag_string("base"),
        args.flag_string("head"),
        args.flag_bool("staged"),
        args.flag_string("from-file"),
        None,
    ) {
        Ok(report) => report,
        Err(error) => return Some(emit_error("VERIFY_ERROR", error.to_string())),
    };
    let snapshot = read_checkpointed_index_health_snapshot(&root).ok();
    let facts = snapshot.and_then(|s| decode_repository_facts(s).ok());
    let total_nodes = facts
        .as_ref()
        .and_then(|f| f["graph"]["nodes"].as_array().map(Vec::len))
        .unwrap_or(0);
    let impact_payload = json!({
        "schemaVersion": 1,
        "base": report["base"],
        "head": report["head"],
        "mergeBase": report["mergeBase"],
        "range": report["range"],
        "verdict": report["verdict"],
        "changedFiles": report["changedFiles"],
        "changedSymbols": report["changedSymbols"],
        "recommendedTests": report["recommendedTests"],
        "findings": report["findings"],
        "summary": report["summary"],
        "indexedNodes": total_nodes,
    });
    if let Some(output_path) = args.flag_string("output") {
        let target = if Path::new(output_path).is_absolute() {
            std::path::PathBuf::from(output_path)
        } else {
            root.join(output_path)
        };
        let bytes = serde_json::to_vec_pretty(&impact_payload).unwrap_or_default();
        if let Err(error) = write_atomic_regular(&target, &bytes) {
            return Some(emit_error("IO_ERROR", error.to_string()));
        }
    }
    if args.flag_bool("json") || args.flag_string("format") == Some("json") {
        return Some(print_json(&impact_payload));
    }
    let changed_syms = impact_payload["changedSymbols"]
        .as_array()
        .map_or(0, Vec::len);
    let rec_tests = impact_payload["recommendedTests"]
        .as_array()
        .map_or(0, Vec::len);
    println!(
        "Impact diff: verdict={}, changedSymbols={}, recommendedTests={}",
        impact_payload["verdict"].as_str().unwrap_or("PASS"),
        changed_syms,
        rec_tests
    );
    Some(0)
}
