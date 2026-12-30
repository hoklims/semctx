use super::{csv_list, emit_error, print_json, resolve_root};
use crate::mcp_dispatch::{control_graph, control_impact};
use semctx_cli_args::ParsedArgs;
use semctx_index_snapshot::ReadinessError;
use serde_json::json;

pub(super) fn run_control(args: &ParsedArgs<'_>) -> Option<i32> {
    let sub = args.positionals().get(1).copied();
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };
    match sub {
        Some("graph") => {
            let Some(report) = control_graph::descriptive_report(&root) else {
                return Some(emit_error("STORE_ERROR", "unable to build control graph"));
            };
            Some(print_json(&report))
        }
        Some("impact") => {
            let sources = if let Some(s) = args.positionals().get(2).copied() {
                vec![s.to_owned()]
            } else {
                csv_list(args, "source")
            };
            if sources.is_empty() {
                return Some(emit_error(
                    "INVALID_TASK_INPUT",
                    "usage: semctx control impact <coordinate-id> [--max-depth N]",
                ));
            }
            let mut req = json!({ "sourceIds": sources });
            if let Some(d) = args
                .flag_string("max-depth")
                .and_then(|v| v.parse::<u64>().ok())
            {
                req["maxDepth"] = json!(d);
            }
            if let Some(r) = args
                .flag_string("max-results")
                .and_then(|v| v.parse::<u64>().ok())
            {
                req["maxResults"] = json!(r);
            }
            let Some(report) = control_impact::report(&root, &req) else {
                return Some(emit_error(
                    "STORE_ERROR",
                    "unable to compute control impact",
                ));
            };
            Some(print_json(&report))
        }
        // Fail-closed: planning, authorization verification, target proposals, and advanced
        // control operations require their canonical native evaluators rather than status shortcuts.
        Some(
            "plan"
            | "verify-authorization"
            | "target-propose"
            | "explain-why"
            | "trace"
            | "traversal"
            | "compare-architecture"
            | "explorer"
            | "bind-scope"
            | "frame-task"
            | "plan-change"
            | "reconcile-diff"
            | "authorize-transition"
            | "authorize-step"
            | "authorize-deletion",
        ) => None,
        None => {
            println!(
                "Usage: semctx control <graph|impact|explain-why|trace|plan|compare-architecture|bind-scope|verify-authorization|target-propose|...> [options]"
            );
            Some(0)
        }
        Some(other) => {
            eprintln!("ERROR [INVALID_TASK_INPUT] unknown 'control' subcommand: {other}");
            Some(2)
        }
    }
}

pub(super) fn run_inspect(args: &ParsedArgs<'_>) -> Option<i32> {
    let kind = args.positionals().get(1).copied()?;
    let query = args.positionals().get(2).copied().unwrap_or("");
    if query.is_empty() {
        return Some(emit_error(
            "INVALID_TASK_INPUT",
            format!("usage: semctx inspect {kind} <query>"),
        ));
    }
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };
    let unknown_kind = !crate::inspect_sql::is_known_kind(kind);
    let effective_kind = if unknown_kind { "any" } else { kind };
    let report = match crate::inspect_sql::inspect_with_readiness(&root, effective_kind, query) {
        Ok(Some(report)) => report,
        Ok(None) => return Some(emit_error("STORE_ERROR", "unable to inspect repository index")),
        Err(ReadinessError::ConfigNotFound) => {
            return Some(emit_error(
                "CONFIG_NOT_FOUND",
                "Semctx configuration was not found",
            ));
        }
        Err(ReadinessError::RepoNotIndexed) => {
            return Some(emit_error("REPO_NOT_INDEXED", "Repository is not indexed"));
        }
        Err(ReadinessError::ConfigInvalid) => {
            return Some(emit_error(
                "CONFIG_INVALID",
                "Semctx configuration is invalid",
            ));
        }
        Err(error) => return Some(emit_error("STORE_ERROR", format!("{error:?}"))),
    };
    let color = crate::index_v2_shared::color_enabled();
    let rendered = if args.flag_bool("json") {
        match serde_json::to_string_pretty(&report) {
            Ok(rendered) => rendered,
            Err(error) => return Some(emit_error("INTERNAL_ERROR", error.to_string())),
        }
    } else {
        match crate::inspect_sql::render_text(&report, color) {
            Some(rendered) => rendered,
            None => return Some(emit_error("INTERNAL_ERROR", "unable to render inspect report")),
        }
    };
    if unknown_kind {
        eprintln!(
            "{} unknown inspect kind \"{kind}\", searching all kinds",
            crate::index_v2_shared::paint("WARN", 33, color)
        );
    }
    println!("{rendered}");
    Some(0)
}

pub(super) fn run_migrate(args: &ParsedArgs<'_>) -> Option<i32> {
    let sub = args.positionals().get(1).copied();
    match sub {
        // Only the anchored planner can report a config migration. Unsupported
        // plans and operations must keep the original scope refusal.
        Some("config" | "anchors") => None,
        other => {
            eprintln!(
                "ERROR [INVALID_TASK_INPUT] unknown 'migrate' subcommand: {}",
                other.unwrap_or("(none)")
            );
            Some(2)
        }
    }
}
