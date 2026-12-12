use super::{
    csv_list, emit_error, ensure_real_dir, normalize_change_id, print_json, resolve_root,
    write_atomic_regular,
};
use crate::index_repository;
use crate::semantic_check::compare_semantic_text;
use crate::semantic_slice::{ObservedModel, string, strings, values};
use semctx_cli_args::ParsedArgs;
use semctx_index_snapshot::{
    ReadinessError, decode_repository_facts, decode_sql_facts,
    read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const VALID_LIFECYCLES: &[&str] = &[
    "draft",
    "active",
    "verified",
    "partial",
    "blocked",
    "stale",
    "superseded",
];

const PROVEN_STATUSES: &[&str] = &["tested", "statically_verified", "runtime_verified"];

pub(super) fn run(args: &ParsedArgs<'_>) -> Option<i32> {
    let sub = args.positionals().get(1).copied();
    match sub {
        Some("open") => Some(run_open(args)),
        Some("update") => Some(run_update(args)),
        Some("inspect") => Some(run_inspect(args)),
        Some("verify") => run_verify(args),
        Some("close") => run_close(args),
        None => {
            println!("Usage: semctx change <open|update|inspect|verify|close> <id> [options]");
            Some(0)
        }
        Some(other) => {
            eprintln!("ERROR [INVALID_TASK_INPUT] unknown 'change' subcommand: {other}");
            Some(2)
        }
    }
}

fn change_file_path(root: &Path, id: &str) -> PathBuf {
    root.join(".semctx/semantic/changes")
        .join(format!("{id}.sem"))
}

fn render_change_sem(contract: &Value) -> String {
    let id = contract["id"].as_str().unwrap_or("");
    let statement = contract["statement"].as_str().unwrap_or("");
    let lifecycle = contract["lifecycle"].as_str().unwrap_or("active");
    let provenance = contract["provenance"].as_str().unwrap_or("author");
    let mut lines = vec![
        format!("change {id}"),
        format!("  statement: {statement}"),
        format!("  status: {lifecycle}"),
    ];
    if provenance != "author" {
        lines.push(format!("  provenance: {provenance}"));
    }
    for (field, key) in [
        ("serves", "serves"),
        ("preserves", "preserves"),
        ("requiresEvidence", "requires"),
        ("openUnknowns", "unknown"),
    ] {
        if let Some(items) = contract[field].as_array() {
            for item in items.iter().filter_map(Value::as_str) {
                lines.push(format!("  {key}: {item}"));
            }
        }
    }
    if let Some(links) = contract["repositoryLinks"].as_array() {
        for link in links {
            if let Some(r) = link["ref"].as_str() {
                lines.push(format!("  link: {r}"));
            }
        }
    }
    if let Some(tags) = contract["tags"].as_array() {
        for tag in tags.iter().filter_map(Value::as_str) {
            lines.push(format!("  tag: {tag}"));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

fn link_object(raw: &str) -> Value {
    let kind = if raw.starts_with("sym:") {
        "symbol"
    } else if raw.starts_with("inv:") {
        "invariant"
    } else if raw.starts_with("test:") {
        "test"
    } else if raw.starts_with("cap:") {
        "capability"
    } else if raw.starts_with("contract:") {
        "contract"
    } else if raw.starts_with("mod:") {
        "module"
    } else if raw.starts_with("doc:") {
        "document"
    } else if raw.starts_with("mig:") {
        "migration"
    } else {
        "symbol"
    };
    json!({ "kind": kind, "ref": raw })
}

fn merge_unique(existing: &mut Vec<String>, additions: Vec<String>) {
    for item in additions {
        if !existing.contains(&item) {
            existing.push(item);
        }
    }
}

fn run_open(args: &ParsedArgs<'_>) -> i32 {
    let Some(raw_id) = args.positionals().get(2).copied() else {
        return emit_error("INVALID_TASK_INPUT", "usage: semctx change open <id>");
    };
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return emit_error("INVALID_TASK_INPUT", error),
    };
    let id = normalize_change_id(raw_id);
    let lifecycle = if args.flag_bool("draft") {
        "draft"
    } else {
        "active"
    };
    let provenance = args.flag_string("provenance").unwrap_or("author");
    let statement = args
        .flag_string("statement")
        .unwrap_or("TODO: describe the change");
    let links: Vec<Value> = csv_list(args, "link")
        .into_iter()
        .map(|item| link_object(&item))
        .collect();
    let contract = json!({
        "kind": "change",
        "id": id,
        "statement": statement,
        "lifecycle": lifecycle,
        "provenance": provenance,
        "serves": csv_list(args, "serves"),
        "preserves": csv_list(args, "preserves"),
        "requiresEvidence": csv_list(args, "requires"),
        "openUnknowns": csv_list(args, "unknown"),
        "repositoryLinks": links,
        "tags": csv_list(args, "tag"),
    });
    let file_path = change_file_path(&root, &id);
    if let Err(error) = ensure_real_dir(&root.join(".semctx/semantic/changes")) {
        return emit_error("IO_ERROR", error.to_string());
    }
    let rendered = render_change_sem(&contract);
    if let Err(error) = write_atomic_regular(&file_path, rendered.as_bytes()) {
        return emit_error("IO_ERROR", error.to_string());
    }
    if lifecycle == "active" {
        let working = root.join(".semctx/working");
        if let Err(error) = ensure_real_dir(&working) {
            return emit_error("IO_ERROR", error.to_string());
        }
        let pointer = working.join("active-change.sem");
        if let Err(error) = write_atomic_regular(&pointer, rendered.as_bytes()) {
            return emit_error("IO_ERROR", error.to_string());
        }
    }
    if args.flag_bool("json") {
        return print_json(&json!({
            "opened": id,
            "lifecycle": lifecycle,
            "file": file_path.to_string_lossy().replace('\\', "/"),
            "contract": contract,
        }));
    }
    println!("OK opened change {id} [{lifecycle}]");
    println!("{rendered}");
    0
}

fn run_update(args: &ParsedArgs<'_>) -> i32 {
    let Some(raw_id) = args.positionals().get(2).copied() else {
        return emit_error("INVALID_TASK_INPUT", "usage: semctx change update <id>");
    };
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return emit_error("INVALID_TASK_INPUT", error),
    };
    let id = normalize_change_id(raw_id);
    if let Some(status) = args.flag_string("status") {
        if status == "verified" {
            return emit_error(
                "INVALID_TASK_INPUT",
                "cannot set --status verified directly; use 'semctx change close' after composed verification",
            );
        }
        if !VALID_LIFECYCLES.contains(&status) {
            return emit_error(
                "INVALID_TASK_INPUT",
                format!("--status must be a change lifecycle, got \"{status}\""),
            );
        }
    }
    let observed = match ObservedModel::read(&root) {
        Ok(model) => model,
        Err(error) => return emit_error("SEMANTIC_MODEL_INVALID", format!("{error:?}")),
    };
    let Some(existing) = observed.model.changes.get(&id) else {
        return emit_error("INVALID_TASK_INPUT", format!("no change contract \"{id}\""));
    };
    let mut serves: Vec<String> = strings(existing, "serves").map(str::to_owned).collect();
    let mut preserves: Vec<String> = strings(existing, "preserves").map(str::to_owned).collect();
    let mut requires: Vec<String> = strings(existing, "requiresEvidence")
        .map(str::to_owned)
        .collect();
    let mut unknowns: Vec<String> = strings(existing, "openUnknowns")
        .map(str::to_owned)
        .collect();
    let mut tags: Vec<String> = strings(existing, "tags").map(str::to_owned).collect();
    let mut links: Vec<String> = values(existing, "repositoryLinks")
        .filter_map(|link| link["ref"].as_str().map(str::to_owned))
        .collect();

    merge_unique(&mut serves, csv_list(args, "serves"));
    merge_unique(&mut preserves, csv_list(args, "preserves"));
    merge_unique(&mut requires, csv_list(args, "requires"));
    merge_unique(&mut unknowns, csv_list(args, "unknown"));
    merge_unique(&mut tags, csv_list(args, "tag"));
    merge_unique(&mut links, csv_list(args, "link"));

    let resolved_unknowns = csv_list(args, "resolve-unknown");
    if !resolved_unknowns.is_empty() {
        for unk_id in &resolved_unknowns {
            let proven = observed.model.nodes.get(unk_id).is_some_and(|node| {
                node["kind"] == "unknown"
                    && node["relations"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|relation| relation["kind"] == "proved_by")
                        .filter_map(|relation| observed.model.nodes.get(relation["to"].as_str()?))
                        .any(|ev| {
                            ev["kind"] == "evidence"
                                && ev["status"]
                                    .as_str()
                                    .is_some_and(|s| PROVEN_STATUSES.contains(&s))
                        })
            });
            if !proven {
                return emit_error(
                    "INVALID_TASK_INPUT",
                    format!(
                        "cannot resolve unknown \"{unk_id}\" without a proved_by relation to proved evidence"
                    ),
                );
            }
        }
        unknowns.retain(|item| !resolved_unknowns.contains(item));
    }

    let statement = args
        .flag_string("statement")
        .unwrap_or_else(|| string(existing, "statement"));
    let lifecycle = args
        .flag_string("status")
        .unwrap_or_else(|| string(existing, "lifecycle"));
    let provenance = args
        .flag_string("provenance")
        .unwrap_or_else(|| string(existing, "provenance"));
    let link_values: Vec<Value> = links.iter().map(|item| link_object(item)).collect();
    let updated = json!({
        "kind": "change",
        "id": id,
        "statement": statement,
        "lifecycle": lifecycle,
        "provenance": provenance,
        "serves": serves,
        "preserves": preserves,
        "requiresEvidence": requires,
        "openUnknowns": unknowns,
        "repositoryLinks": link_values,
        "tags": tags,
    });
    let file_path = change_file_path(&root, &id);
    let rendered = render_change_sem(&updated);
    if let Err(error) = write_atomic_regular(&file_path, rendered.as_bytes()) {
        return emit_error("IO_ERROR", error.to_string());
    }
    let pointer = root.join(".semctx/working/active-change.sem");
    if let Ok(content) = fs::read_to_string(&pointer)
        && content.lines().any(|line| {
            line.trim()
                .strip_prefix("change ")
                .is_some_and(|rest| rest.trim() == id)
        })
        && let Err(error) = write_atomic_regular(&pointer, rendered.as_bytes())
    {
        return emit_error("IO_ERROR", error.to_string());
    }
    if args.flag_bool("json") {
        return print_json(&json!({ "updated": id, "contract": updated }));
    }
    println!("OK updated change {id}");
    println!("{rendered}");
    0
}

fn run_inspect(args: &ParsedArgs<'_>) -> i32 {
    let Some(raw_id) = args.positionals().get(2).copied() else {
        return emit_error("INVALID_TASK_INPUT", "usage: semctx change inspect <id>");
    };
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return emit_error("INVALID_TASK_INPUT", error),
    };
    let id = normalize_change_id(raw_id);
    let observed = match ObservedModel::read(&root) {
        Ok(model) => model,
        Err(error) => return emit_error("SEMANTIC_MODEL_INVALID", format!("{error:?}")),
    };
    let Some(change) = observed.model.changes.get(&id) else {
        return emit_error("INVALID_TASK_INPUT", format!("no change contract \"{id}\""));
    };
    if args.flag_bool("json") {
        return print_json(change);
    }
    println!("{id}\n{}", render_change_sem(change));
    0
}

fn collect_finding_nodes(
    findings: &[Value],
    touched_ids: &mut BTreeSet<String>,
    block_node_ids: &mut BTreeSet<String>,
    warn_node_ids: &mut BTreeSet<String>,
) {
    for finding in findings {
        let sev = finding["severity"].as_str().unwrap_or("");
        let Some(nids) = finding["nodeIds"].as_array() else {
            continue;
        };
        for nid in nids.iter().filter_map(Value::as_str) {
            touched_ids.insert(nid.to_owned());
            match sev {
                "block" => {
                    block_node_ids.insert(nid.to_owned());
                }
                "warn" => {
                    warn_node_ids.insert(nid.to_owned());
                }
                _ => {}
            }
        }
    }
}

fn collect_invariant_footprint(
    node: &Value,
    graph_node_ids: &BTreeSet<String>,
    adj_by_node: &BTreeMap<String, Vec<String>>,
) -> BTreeSet<String> {
    let mut footprint = BTreeSet::new();
    for link in values(node, "repositoryLinks") {
        let Some(r) = link["ref"].as_str() else {
            continue;
        };
        if !graph_node_ids.contains(r) {
            continue;
        }
        footprint.insert(r.to_owned());
        if let Some(neighbors) = adj_by_node.get(r) {
            footprint.extend(neighbors.iter().cloned());
        }
    }
    footprint
}

fn compose_change_verify(
    root: &Path,
    id: &str,
    base: Option<&str>,
    head: Option<&str>,
    staged: bool,
    from_file: Option<&str>,
) -> Result<Value, (String, String)> {
    let observed = ObservedModel::read(root)
        .map_err(|error| ("SEMANTIC_MODEL_INVALID".to_owned(), format!("{error:?}")))?;
    let Some(contract) = observed.model.changes.get(id) else {
        return Err((
            "INVALID_TASK_INPUT".to_owned(),
            format!("no change contract \"{id}\" (open it first)"),
        ));
    };
    let snapshot = read_checkpointed_index_health_snapshot(root)
        .map_err(|error| ("REPO_NOT_INDEXED".to_owned(), format!("{error:?}")))?;
    let facts = decode_repository_facts(snapshot)
        .map_err(|error| ("STORE_ERROR".to_owned(), error.to_string()))?;
    let verify_report = index_repository::verify::verify_diff_for_command(
        root, base, head, staged, from_file, None,
    )
    .map_err(|error| ("VERIFY_ERROR".to_owned(), error.to_string()))?;

    let mut graph_node_ids: BTreeSet<String> = BTreeSet::new();
    let mut adj_by_node: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(nodes) = facts["graph"]["nodes"].as_array() {
        for node in nodes {
            if let Some(nid) = node["id"].as_str() {
                graph_node_ids.insert(nid.to_owned());
            }
        }
    }
    if let Some(edges) = facts["graph"]["edges"].as_array() {
        for edge in edges {
            if let (Some(from), Some(to)) = (edge["from"].as_str(), edge["to"].as_str()) {
                adj_by_node
                    .entry(from.to_owned())
                    .or_default()
                    .push(to.to_owned());
                adj_by_node
                    .entry(to.to_owned())
                    .or_default()
                    .push(from.to_owned());
            }
        }
    }

    let mut block_node_ids: BTreeSet<String> = BTreeSet::new();
    let mut warn_node_ids: BTreeSet<String> = BTreeSet::new();
    let mut touched_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(syms) = verify_report["changedSymbols"].as_array() {
        for sym in syms {
            if let Some(sid) = sym["id"].as_str() {
                touched_ids.insert(sid.to_owned());
            }
        }
    }
    if let Some(findings) = verify_report["findings"].as_array() {
        collect_finding_nodes(
            findings,
            &mut touched_ids,
            &mut block_node_ids,
            &mut warn_node_ids,
        );
    }

    let mut findings: Vec<Value> = Vec::new();
    let mut stale: Vec<Value> = Vec::new();

    match verify_report["verdict"].as_str().unwrap_or("BLOCK") {
        "BLOCK" => {
            let blocks = verify_report["summary"]["blockCount"].as_u64().unwrap_or(0);
            findings.push(json!({
                "kind": "underlying_block",
                "severity": "block",
                "message": format!("verify diff returned BLOCK ({blocks} blocking finding(s))"),
                "refs": [],
            }));
        }
        "WARN" => {
            let warns = verify_report["summary"]["warnCount"].as_u64().unwrap_or(0);
            findings.push(json!({
                "kind": "underlying_warn",
                "severity": "warn",
                "message": format!("verify diff returned WARN ({warns} advisory finding(s))"),
                "refs": [],
            }));
        }
        _ => {}
    }

    // Preserved invariants
    let mut preserved_ids: Vec<&str> = strings(contract, "preserves").collect();
    preserved_ids.sort_by(|a, b| compare_semantic_text(a, b));
    let mut preserved = Vec::new();
    let lifecycle = string(contract, "lifecycle");
    for inv_id in &preserved_ids {
        let Some(node) = observed
            .model
            .nodes
            .get(*inv_id)
            .filter(|n| string(n, "kind") == "invariant")
        else {
            preserved.push(json!({
                "id": inv_id,
                "statement": "(not declared)",
                "critical": false,
                "state": "missing",
                "footprint": [],
            }));
            let f = json!({
                "kind": "dangling_reference",
                "severity": "stale",
                "message": format!("preserved invariant \"{inv_id}\" is not declared in the semantic model"),
                "refs": [inv_id],
            });
            findings.push(f.clone());
            stale.push(f);
            continue;
        };
        let critical = strings(node, "tags").any(|tag| tag == "critical");
        let footprint = collect_invariant_footprint(node, &graph_node_ids, &adj_by_node);
        let footprint_vec: Vec<String> = footprint.iter().cloned().collect();
        let status = string(node, "status");
        let state = if status == "contradicted" {
            findings.push(json!({
                "kind": "invariant_contradicted",
                "severity": "block",
                "message": format!("preserved invariant \"{inv_id}\" is marked contradicted"),
                "refs": [inv_id],
            }));
            "contradicted"
        } else if footprint
            .iter()
            .any(|id| block_node_ids.contains(id) || warn_node_ids.contains(id))
        {
            let mut refs = vec![(*inv_id).to_owned()];
            refs.extend(footprint_vec.iter().cloned());
            if critical {
                findings.push(json!({
                    "kind": "critical_invariant_unproven",
                    "severity": "block",
                    "message": format!("critical invariant \"{inv_id}\" is touched by the change with no covering test"),
                    "refs": refs,
                }));
            } else if lifecycle == "active" {
                findings.push(json!({
                    "kind": "invariant_unproven",
                    "severity": "warn",
                    "message": format!("invariant \"{inv_id}\" is touched with no covering test"),
                    "refs": refs,
                }));
            }
            "unproven"
        } else if footprint.iter().any(|id| touched_ids.contains(id)) {
            "proved"
        } else {
            "untouched"
        };
        preserved.push(json!({
            "id": inv_id,
            "statement": string(node, "statement"),
            "critical": critical,
            "state": state,
            "footprint": footprint_vec,
        }));
    }

    // Superseded/contradicted/stale decisions justifying a preserved invariant
    let config_json = fs::read_to_string(root.join(".semctx/config.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
    let superseded_decision_severity = config_json
        .as_ref()
        .and_then(|cfg| {
            cfg.get("semantic")?
                .get("supersededDecisionSeverity")?
                .as_str()
        })
        .unwrap_or("warn");
    if superseded_decision_severity != "off" {
        let preserved_set: BTreeSet<&str> = preserved_ids.iter().copied().collect();
        let mut superseded_targets: BTreeSet<&str> = BTreeSet::new();
        for node in observed.model.nodes.values() {
            for rel in values(node, "relations") {
                if rel["kind"] == "supersedes"
                    && let Some(target) = rel["to"].as_str()
                {
                    superseded_targets.insert(target);
                }
            }
        }
        let mut decision_ids: Vec<&str> = observed
            .model
            .nodes
            .iter()
            .filter(|(_, n)| string(n, "kind") == "decision")
            .map(|(k, _)| k.as_str())
            .collect();
        decision_ids.sort_by(|a, b| compare_semantic_text(a, b));
        for dec_id in decision_ids {
            let Some(decision) = observed.model.nodes.get(dec_id) else {
                continue;
            };
            let justifies_preserved = values(decision, "relations").any(|rel| {
                rel["kind"] == "justifies"
                    && rel["to"]
                        .as_str()
                        .is_some_and(|t| preserved_set.contains(t))
            });
            let dec_status = string(decision, "status");
            let is_superseded = superseded_targets.contains(dec_id)
                || dec_status == "contradicted"
                || dec_status == "stale";
            if justifies_preserved && is_superseded {
                findings.push(json!({
                    "kind": "superseded_decision",
                    "severity": if superseded_decision_severity == "block" { "block" } else { "warn" },
                    "message": format!("active change relies on superseded/contradicted decision \"{dec_id}\""),
                    "refs": [dec_id],
                }));
            }
        }
    }

    // Required evidence
    let mut ev_ids: Vec<&str> = strings(contract, "requiresEvidence").collect();
    ev_ids.sort_by(|a, b| compare_semantic_text(a, b));
    let mut proved_evidence = Vec::new();
    let mut pending_evidence = Vec::new();
    for ev_id in &ev_ids {
        let Some(node) = observed.model.nodes.get(*ev_id) else {
            pending_evidence.push(json!({
                "id": ev_id,
                "statement": "(not declared)",
                "proved": false,
                "status": "missing",
            }));
            let f = json!({
                "kind": "dangling_reference",
                "severity": "stale",
                "message": format!("required evidence \"{ev_id}\" is not declared in the semantic model"),
                "refs": [ev_id],
            });
            findings.push(f.clone());
            stale.push(f);
            continue;
        };
        let status = string(node, "status");
        let proved = PROVEN_STATUSES.contains(&status);
        let entry = json!({
            "id": ev_id,
            "statement": string(node, "statement"),
            "proved": proved,
            "status": status,
        });
        if proved {
            proved_evidence.push(entry);
        } else {
            pending_evidence.push(entry);
            findings.push(json!({
                "kind": "required_evidence_pending",
                "severity": "warn",
                "message": format!("required evidence \"{ev_id}\" is not yet proven (status: {status})"),
                "refs": [ev_id],
            }));
        }
    }

    // Open unknowns (honor semantic.openUnknownSeverity from .semctx/config.json)
    let open_unknown_severity = fs::read_to_string(root.join(".semctx/config.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|cfg| {
            cfg.get("semantic")?
                .get("openUnknownSeverity")?
                .as_str()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "warn".to_owned());
    let mut unk_ids: Vec<&str> = strings(contract, "openUnknowns").collect();
    unk_ids.sort_by(|a, b| compare_semantic_text(a, b));
    let mut open_unknowns = Vec::new();
    for unk_id in &unk_ids {
        let node = observed.model.nodes.get(*unk_id);
        let critical = node.is_some_and(|n| strings(n, "tags").any(|tag| tag == "critical"));
        open_unknowns.push(json!({
            "id": unk_id,
            "statement": node.map_or("(not declared)", |n| string(n, "statement")),
            "critical": critical,
            "present": node.is_some(),
        }));
        if critical {
            findings.push(json!({
                "kind": "critical_open_unknown",
                "severity": "block",
                "message": format!("critical unknown \"{unk_id}\" remains open"),
                "refs": [unk_id],
            }));
        } else if open_unknown_severity == "block" {
            findings.push(json!({
                "kind": "open_unknown",
                "severity": "block",
                "message": format!("open unknown \"{unk_id}\" is unresolved (blocking by policy)"),
                "refs": [unk_id],
            }));
        } else if open_unknown_severity != "off" {
            findings.push(json!({
                "kind": "open_unknown",
                "severity": "warn",
                "message": format!("open unknown \"{unk_id}\" is unresolved"),
                "refs": [unk_id],
            }));
        }
    }

    // Stale repository links on scope owners
    let mut scope_ids: BTreeSet<String> = BTreeSet::new();
    scope_ids.insert(id.to_owned());
    for field in ["preserves", "requiresEvidence", "serves", "openUnknowns"] {
        for item in strings(contract, field) {
            scope_ids.insert(item.to_owned());
        }
    }
    for owner_id in &scope_ids {
        let owner = observed
            .model
            .changes
            .get(owner_id)
            .or_else(|| observed.model.nodes.get(owner_id));
        let Some(owner) = owner else {
            continue;
        };
        for link in values(owner, "repositoryLinks") {
            let Some(ref_str) = link["ref"].as_str() else {
                continue;
            };
            if !graph_node_ids.contains(ref_str) {
                let kind = link["kind"].as_str().unwrap_or("symbol");
                let f = json!({
                    "kind": "stale_link",
                    "severity": "stale",
                    "message": format!("link {kind} \"{ref_str}\" on \"{owner_id}\" no longer resolves (unresolved)"),
                    "refs": [owner_id, ref_str],
                });
                findings.push(f.clone());
                stale.push(f);
            }
        }
    }

    findings.sort_by(|a, b| {
        let rank = |s: &str| match s {
            "block" => 0u8,
            "stale" => 1,
            _ => 2,
        };
        rank(a["severity"].as_str().unwrap_or("warn"))
            .cmp(&rank(b["severity"].as_str().unwrap_or("warn")))
            .then_with(|| {
                compare_semantic_text(
                    a["kind"].as_str().unwrap_or(""),
                    b["kind"].as_str().unwrap_or(""),
                )
            })
    });

    let verdict = if findings.iter().any(|f| f["severity"] == "block") {
        "BLOCKED"
    } else if findings.iter().any(|f| f["severity"] == "stale") {
        "STALE"
    } else if findings.iter().any(|f| f["severity"] == "warn") {
        "PARTIAL"
    } else {
        "VERIFIED"
    };

    Ok(json!({
        "schemaVersion": 1,
        "changeId": id,
        "lifecycle": lifecycle,
        "verdict": verdict,
        "underlying": verify_report,
        "preserved": preserved,
        "provedEvidence": proved_evidence,
        "pendingEvidence": pending_evidence,
        "openUnknowns": open_unknowns,
        "stale": stale,
        "findings": findings,
    }))
}

fn exit_for_verdict(verdict: &str, fail_on: &str) -> i32 {
    match fail_on {
        "none" => 0,
        "partial" => {
            if matches!(verdict, "BLOCKED" | "STALE" | "PARTIAL") {
                3
            } else {
                0
            }
        }
        _ => {
            if matches!(verdict, "BLOCKED" | "STALE") {
                3
            } else {
                0
            }
        }
    }
}

fn is_sql_only_workspace(root: &Path) -> bool {
    match read_checkpointed_index_health_snapshot(root) {
        Ok(snapshot) => decode_sql_facts(snapshot).is_ok(),
        Err(ReadinessError::ActiveSidecars) => true,
        Err(_) => false,
    }
}

fn run_verify(args: &ParsedArgs<'_>) -> Option<i32> {
    let Some(raw_id) = args.positionals().get(2).copied() else {
        return Some(emit_error(
            "INVALID_TASK_INPUT",
            "usage: semctx change verify <id>",
        ));
    };
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };
    if is_sql_only_workspace(&root) {
        return None;
    }
    let id = normalize_change_id(raw_id);
    let report = match compose_change_verify(
        &root,
        &id,
        args.flag_string("base"),
        args.flag_string("head"),
        args.flag_bool("staged"),
        args.flag_string("from-file"),
    ) {
        Ok(report) => report,
        Err((code, msg)) => return Some(emit_error(&code, msg)),
    };
    let verdict = report["verdict"].as_str().unwrap_or("BLOCKED");
    let fail_on = args.flag_string("fail-on").unwrap_or("block");
    let as_json = args.flag_bool("json") || args.flag_string("format") == Some("json");
    if as_json {
        let code = print_json(&report);
        return Some(if code != 0 {
            code
        } else {
            exit_for_verdict(verdict, fail_on)
        });
    }
    println!(
        "{id} [{}] -> {verdict} (underlying verify diff: {})",
        report["lifecycle"].as_str().unwrap_or(""),
        report["underlying"]["verdict"].as_str().unwrap_or("")
    );
    if let Some(items) = report["findings"].as_array() {
        for f in items {
            println!(
                "  [{}] {}: {}",
                f["severity"].as_str().unwrap_or(""),
                f["kind"].as_str().unwrap_or(""),
                f["message"].as_str().unwrap_or("")
            );
        }
    }
    Some(exit_for_verdict(verdict, fail_on))
}

fn run_close(args: &ParsedArgs<'_>) -> Option<i32> {
    let Some(raw_id) = args.positionals().get(2).copied() else {
        return Some(emit_error(
            "INVALID_TASK_INPUT",
            "usage: semctx change close <id>",
        ));
    };
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };
    if is_sql_only_workspace(&root) {
        return None;
    }
    let id = normalize_change_id(raw_id);
    let superseded = args.flag_bool("superseded");
    let next_lifecycle = if superseded {
        "superseded"
    } else {
        let report = match compose_change_verify(
            &root,
            &id,
            args.flag_string("base"),
            args.flag_string("head"),
            args.flag_bool("staged"),
            args.flag_string("from-file"),
        ) {
            Ok(report) => report,
            Err((code, msg)) => return Some(emit_error(&code, msg)),
        };
        let verdict = report["verdict"].as_str().unwrap_or("BLOCKED");
        if verdict != "VERIFIED" {
            return Some(emit_error(
                "CHANGE_NOT_VERIFIED",
                format!("cannot close {id} as verified: composed verdict is {verdict}"),
            ));
        }
        "verified"
    };
    let observed = match ObservedModel::read(&root) {
        Ok(model) => model,
        Err(error) => return Some(emit_error("SEMANTIC_MODEL_INVALID", format!("{error:?}"))),
    };
    let Some(existing) = observed.model.changes.get(&id) else {
        return Some(emit_error(
            "INVALID_TASK_INPUT",
            format!("no change contract \"{id}\""),
        ));
    };
    let mut closed = existing.clone();
    closed["lifecycle"] = json!(next_lifecycle);
    let file_path = change_file_path(&root, &id);
    if let Err(error) = write_atomic_regular(&file_path, render_change_sem(&closed).as_bytes()) {
        return Some(emit_error("IO_ERROR", error.to_string()));
    }
    let pointer = root.join(".semctx/working/active-change.sem");
    if let Ok(content) = fs::read_to_string(&pointer)
        && content.lines().any(|line| {
            line.trim()
                .strip_prefix("change ")
                .is_some_and(|rest| rest.trim() == id)
        })
    {
        let _ = fs::remove_file(&pointer);
    }
    if args.flag_bool("json") {
        return Some(print_json(
            &json!({ "closed": id, "lifecycle": next_lifecycle }),
        ));
    }
    println!("OK closed change {id} [{next_lifecycle}]");
    Some(0)
}
