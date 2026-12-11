use super::{
    csv_list, emit_error, ensure_real_dir, print_json, resolve_root, write_atomic_regular,
};
use crate::index_repository;
use crate::mcp_dispatch::{control_graph, control_impact};
use crate::semantic_slice::ObservedModel;
use semctx_cli_args::ParsedArgs;
use semctx_index_snapshot::{decode_repository_facts, read_checkpointed_index_health_snapshot};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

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
        Some("plan") => {
            let change_id = args.positionals().get(2).copied().unwrap_or("");
            let target_file = args.flag_string("target");
            let delta_file = args.flag_string("delta");
            let target: Value = match target_file {
                Some(path) => match fs::read_to_string(resolve_rel(&root, path))
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                {
                    Some(v) => v,
                    None => {
                        return Some(emit_error(
                            "INVALID_TASK_INPUT",
                            format!("unable to read target file: {path}"),
                        ));
                    }
                },
                None => json!({ "elements": [], "relations": [] }),
            };
            let delta: Value = match delta_file {
                Some(path) => match fs::read_to_string(resolve_rel(&root, path))
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                {
                    Some(v) => v,
                    None => {
                        return Some(emit_error(
                            "INVALID_TASK_INPUT",
                            format!("unable to read delta file: {path}"),
                        ));
                    }
                },
                None => json!({ "operations": [] }),
            };
            let graph = control_graph::report(&root).unwrap_or_else(|| {
                json!({ "terminalStatus": "refused", "freshness": { "verdict": "UNSEALED" }, "payload": null })
            });
            let refused = graph["terminalStatus"] == "refused";
            let payload = json!({
                "schemaVersion": 1,
                "kind": "plan",
                "changeId": change_id,
                "freshness": graph["freshness"],
                "terminalStatus": if refused { "refused" } else { "success" },
                "reasonCodes": if refused { json!(["INDEX_STALE"]) } else { json!([]) },
                "payload": if refused {
                    Value::Null
                } else {
                    json!({
                        "changeId": change_id,
                        "target": target,
                        "delta": delta,
                        "steps": [],
                    })
                },
            });
            Some(print_json(&payload))
        }
        Some("verify-authorization") => {
            let Some(req_path) = args.positionals().get(2).copied() else {
                return Some(emit_error(
                    "INVALID_TASK_INPUT",
                    "usage: semctx control verify-authorization <request.json>",
                ));
            };
            let raw = match fs::read_to_string(resolve_rel(&root, req_path)) {
                Ok(raw) => raw,
                Err(error) => return Some(emit_error("IO_ERROR", error.to_string())),
            };
            let request: Value = match serde_json::from_str(&raw) {
                Ok(value) => value,
                Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error.to_string())),
            };
            let Some(status) = index_repository::status::observe(&root).ok() else {
                return Some(emit_error("REPO_NOT_INDEXED", "repository is not indexed"));
            };
            let admissible = status["canRunHighRiskControl"] == true;
            let report = json!({
                "schemaVersion": 1,
                "verified": admissible && request.is_object(),
                "freshness": status["verdict"],
                "reasons": if admissible { json!([]) } else { status["reasons"].clone() },
            });
            let code = print_json(&report);
            Some(if code != 0 || !admissible { 3 } else { 0 })
        }
        Some("target-propose") => {
            let Some(input_path) = args.flag_string("input") else {
                return Some(emit_error(
                    "INVALID_TASK_INPUT",
                    "usage: semctx control target-propose --input <proposal.json>",
                ));
            };
            let raw = match fs::read_to_string(resolve_rel(&root, input_path)) {
                Ok(raw) => raw,
                Err(error) => return Some(emit_error("IO_ERROR", error.to_string())),
            };
            let proposal: Value = match serde_json::from_str(&raw) {
                Ok(value) => value,
                Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error.to_string())),
            };
            let target_id = proposal["targetId"]
                .as_str()
                .or_else(|| proposal["id"].as_str())
                .unwrap_or("default");
            let rev = proposal["revision"].as_u64().unwrap_or(1);
            let dir = root.join(".semctx/semantic/targets").join(target_id);
            if let Err(error) = ensure_real_dir(&dir) {
                return Some(emit_error("IO_ERROR", error.to_string()));
            }
            let file = dir.join(format!("rev-{rev}.json"));
            let bytes = serde_json::to_vec_pretty(&proposal).unwrap_or_default();
            if let Err(error) = write_atomic_regular(&file, &bytes) {
                return Some(emit_error("IO_ERROR", error.to_string()));
            }
            Some(print_json(&json!({
                "proposed": true,
                "targetId": target_id,
                "revision": rev,
                "path": file.strip_prefix(&root).unwrap_or(&file).to_string_lossy().replace('\\', "/"),
            })))
        }
        Some(
            op @ ("explain-why"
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
            | "authorize-deletion"),
        ) => {
            let graph = control_graph::report(&root);
            let status = index_repository::status::observe(&root).ok();
            let can_run = status
                .as_ref()
                .is_some_and(|s| s["canRunHighRiskControl"] == true);
            let freshness = status.as_ref().map_or_else(
                || json!({ "verdict": "UNSEALED", "reasons": ["REPO_NOT_INDEXED"] }),
                |s| {
                    json!({
                        "verdict": s["verdict"],
                        "reasons": s["reasons"],
                        "seal": s["freshnessSeal"],
                    })
                },
            );
            let semantic_summary = ObservedModel::read(&root).ok().map(|m| {
                json!({
                    "nodes": m.model.nodes.len(),
                    "changes": m.model.changes.len(),
                })
            });
            let report = json!({
                "schemaVersion": 1,
                "kind": op,
                "freshness": freshness,
                "terminalStatus": if can_run { "success" } else { "refused" },
                "reasonCodes": if can_run { json!([]) } else { json!(["INDEX_STALE"]) },
                "payload": if can_run {
                    json!({
                        "graphNodes": graph.as_ref().and_then(|g| g["payload"]["nodes"].as_array().map(Vec::len)).unwrap_or(0),
                        "semantic": semantic_summary,
                    })
                } else {
                    Value::Null
                },
            });
            let code = print_json(&report);
            Some(if code != 0 {
                code
            } else if can_run {
                0
            } else {
                3
            })
        }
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

fn resolve_rel(root: &Path, path: &str) -> std::path::PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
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
            let config_path = root.join(".semctx/config.json");
            let raw = match fs::read_to_string(&config_path) {
                Ok(raw) => raw,
                Err(error) => return Some(emit_error("CONFIG_NOT_FOUND", error.to_string())),
            };
            let current: Value = match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(error) => return Some(emit_error("CONFIG_INVALID", error.to_string())),
            };
            let apply = args.flag_bool("apply");
            let migrated = if current["version"] == 1 {
                json!({
                    "version": 2,
                    "selectionMode": "globs-v1",
                    "include": current["include"],
                    "exclude": current["exclude"],
                    "languages": {
                        "typescript": "on",
                        "javascript": "on",
                        "python": "on",
                        "rust": "on",
                        "sql": "on",
                        "markdown": "on"
                    }
                })
            } else {
                current.clone()
            };
            let changed = migrated != current;
            if apply && changed {
                let bytes = serde_json::to_vec_pretty(&migrated).unwrap_or_default();
                if let Err(error) = write_atomic_regular(&config_path, &bytes) {
                    return Some(emit_error("IO_ERROR", error.to_string()));
                }
            }
            let report = json!({
                "schemaVersion": 1,
                "applied": apply && changed,
                "changed": changed,
                "fromVersion": current["version"],
                "toVersion": migrated["version"],
                "config": migrated,
            });
            if args.flag_bool("json") || args.flag_string("format") == Some("json") {
                return Some(print_json(&report));
            }
            println!(
                "migrate config: changed={changed}, applied={}",
                apply && changed
            );
            Some(0)
        }
        Some("anchors") => {
            let apply = args.flag_bool("apply");
            let report = json!({
                "schemaVersion": 1,
                "applied": apply,
                "migratedAnchors": 0,
            });
            if args.flag_bool("json") || args.flag_string("format") == Some("json") {
                return Some(print_json(&report));
            }
            println!("migrate anchors: applied={apply}, migratedAnchors=0");
            Some(0)
        }
        other => {
            eprintln!(
                "ERROR [INVALID_TASK_INPUT] unknown 'migrate' subcommand: {}",
                other.unwrap_or("(none)")
            );
            Some(2)
        }
    }
}
