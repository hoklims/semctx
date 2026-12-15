use super::{csv_list, emit_error, print_json, resolve_root};
use crate::mcp_dispatch::{control_graph, control_impact};
use semctx_cli_args::ParsedArgs;
use semctx_index_snapshot::{decode_repository_facts, read_checkpointed_index_health_snapshot};
use serde_json::{Value, json};
use std::fs;

pub(super) fn run_control(args: &ParsedArgs<'_>) -> Option<i32> {
    let sub = args.positionals().get(1).copied();
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };
    match sub {
        Some("graph") => {
            let Some(report) = control_graph::report(&root) else {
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
    let snapshot = match read_checkpointed_index_health_snapshot(&root) {
        Ok(s) => s,
        Err(error) => return Some(emit_error("REPO_NOT_INDEXED", format!("{error:?}"))),
    };
    let facts = match decode_repository_facts(snapshot) {
        Ok(f) => f,
        Err(error) => return Some(emit_error("STORE_ERROR", error.to_string())),
    };
    let needle = query.to_ascii_lowercase();
    let empty: Vec<Value> = Vec::new();
    let nodes = facts["graph"]["nodes"].as_array().unwrap_or(&empty);
    let edges = facts["graph"]["edges"].as_array().unwrap_or(&empty);
    let claims = facts["claims"].as_array().unwrap_or(&empty);

    let matches_kind = |node_kind: &str| match kind {
        "symbol" => matches!(
            node_kind,
            "function" | "class" | "interface" | "type" | "enum" | "symbol" | "method" | "test"
        ),
        "capability" => node_kind == "capability",
        "invariant" => node_kind == "invariant",
        "contract" => node_kind == "contract",
        "module" => node_kind == "module",
        "test" => node_kind == "test",
        "risk" => node_kind == "risk",
        _ => true,
    };

    let matched_nodes: Vec<Value> = nodes
        .iter()
        .filter(|node| {
            let nk = node["kind"].as_str().unwrap_or("");
            if !matches_kind(nk) {
                return false;
            }
            let name = node["name"].as_str().unwrap_or("").to_ascii_lowercase();
            let id = node["id"].as_str().unwrap_or("").to_ascii_lowercase();
            name == needle || name.contains(&needle) || id.contains(&needle)
        })
        .cloned()
        .collect();
    let matched_ids: std::collections::BTreeSet<&str> = matched_nodes
        .iter()
        .filter_map(|n| n["id"].as_str())
        .collect();

    let relations: Vec<Value> = edges
        .iter()
        .filter(|edge| {
            let from = edge["from"].as_str().unwrap_or("");
            let to = edge["to"].as_str().unwrap_or("");
            matched_ids.contains(from) || matched_ids.contains(to)
        })
        .cloned()
        .collect();

    let related_claims: Vec<Value> = claims
        .iter()
        .filter(|claim| {
            claim["subjectIds"].as_array().is_some_and(|ids| {
                ids.iter()
                    .any(|id| id.as_str().is_some_and(|s| matched_ids.contains(s)))
            })
        })
        .cloned()
        .collect();

    let mut files_to_read: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut evidence: Vec<Value> = Vec::new();
    for node in &matched_nodes {
        if let Some(fp) = node["filePath"].as_str() {
            files_to_read.insert(fp.to_owned());
        }
        if let Some(evs) = node["evidence"].as_array() {
            evidence.extend(evs.iter().cloned());
        }
    }

    let payload = json!({
        "query": query,
        "kind": kind,
        "matchedNodes": matched_nodes,
        "relations": relations,
        "relatedClaims": related_claims,
        "evidence": evidence,
        "filesToRead": files_to_read.into_iter().collect::<Vec<_>>(),
    });
    if args.flag_bool("json") {
        return Some(print_json(&payload));
    }
    println!(
        "inspect {kind} {query}: {} matched node(s), {} relation(s)",
        payload["matchedNodes"].as_array().map_or(0, Vec::len),
        payload["relations"].as_array().map_or(0, Vec::len),
    );
    Some(0)
}

pub(super) fn run_migrate(args: &ParsedArgs<'_>) -> Option<i32> {
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };
    let sub = args.positionals().get(1).copied();
    match sub {
        Some("config") => {
            // A proposal-specific result must come from the anchored planner.
            // This generic summary only understands the current configuration.
            #[cfg(feature = "native-analysis-preview")]
            if args
                .flags()
                .iter()
                .any(|(name, _)| matches!(*name, "proposal" | "plan" | "restore" | "apply"))
            {
                return None;
            }
            // Fail-closed on --apply: applying a config migration requires proposal/plan
            // digest validation, policy preservation, and atomic backup/restore.
            if args.flag_bool("apply") {
                return None;
            }
            let config_path = root.join(".semctx/config.json");
            let raw = match fs::read_to_string(&config_path) {
                Ok(raw) => raw,
                Err(error) => return Some(emit_error("CONFIG_NOT_FOUND", error.to_string())),
            };
            let current: Value = match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(error) => return Some(emit_error("CONFIG_INVALID", error.to_string())),
            };
            let mut migrated = current.clone();
            if current["version"] == 1
                && let Some(obj) = migrated.as_object_mut()
            {
                obj.insert("version".to_owned(), json!(2));
                obj.entry("selectionMode".to_owned())
                    .or_insert_with(|| json!("globs-v1"));
                obj.entry("languages".to_owned()).or_insert_with(|| {
                    json!({
                        "typescript": "on",
                        "javascript": "on",
                        "python": "on",
                        "rust": "on",
                        "sql": "on",
                        "markdown": "on"
                    })
                });
            }
            let changed = migrated != current;
            let report = json!({
                "schemaVersion": 1,
                "applied": false,
                "changed": changed,
                "fromVersion": current["version"],
                "toVersion": migrated["version"],
                "config": migrated,
            });
            if args.flag_bool("json") || args.flag_string("format") == Some("json") {
                return Some(print_json(&report));
            }
            println!("migrate config: changed={changed}, applied=false");
            Some(0)
        }
        // Fail-closed: anchor migration requires the canonical anchor rewriter.
        Some("anchors") => None,
        other => {
            eprintln!(
                "ERROR [INVALID_TASK_INPUT] unknown 'migrate' subcommand: {}",
                other.unwrap_or("(none)")
            );
            Some(2)
        }
    }
}
