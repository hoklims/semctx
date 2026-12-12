use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::Metadata;
use std::path::Path;

use semantic_dsl_native::parse_semantic_source;
use semctx_cli_args::parse_args;
use semctx_index_snapshot::{
    IndexHealthSnapshot, ReadinessError, decode_repository_facts,
    read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};

use crate::semantic_slice::source_tree;

mod lifecycle;
mod links;
mod render;

pub(crate) use links::Index as RepositoryLinkIndex;

const REASONS: &[&str] = &[
    "SEMANTIC_DSL_INVALID",
    "DUPLICATE_SEMANTIC_ID",
    "INVALID_SEMANTIC_ID",
    "DANGLING_SEMANTIC_REFERENCE",
    "STALE_REPOSITORY_LINK",
    "DURABLE_ANCHOR_IS_TRANSIENT",
    "DEPRECATED_SYMBOL_ANCHOR",
    "ACTIVE_CHANGE_POINTER_INVALID",
    "ACTIVE_CHANGE_POINTER_MISSING",
    "ACTIVE_CHANGE_POINTER_MISMATCH",
    "ACTIVE_CHANGE_OBSOLETE",
    "EVIDENCE_BASELINE_INVALID",
    "EVIDENCE_BASELINE_STALE",
    "EVIDENCE_BASELINE_SUPERSEDED",
];

fn reason_rank(code: &str) -> usize {
    REASONS
        .iter()
        .position(|reason| *reason == code)
        .unwrap_or(REASONS.len())
}

type Failure = (&'static str, String);

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&tokens);
    if args.positionals() != ["semantic", "check"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    Some(
        match check(Path::new(args.flag_string("root").unwrap_or("."))) {
            Ok(report) => {
                if args.flag_bool("json") {
                    println!("{report:#}");
                } else {
                    render::write(&report);
                }
                i32::from(report["ok"] != true)
            }
            Err((code, message)) => {
                eprintln!("ERROR [{code}] {message}");
                1
            }
        },
    )
}

pub(crate) fn mcp_report(root: &Path) -> Value {
    check(root).unwrap_or_else(|(code, _)| json!({"readinessError":code}))
}

fn failure(code: &'static str, error: impl std::fmt::Debug) -> Failure {
    (code, format!("{error:?}"))
}

fn snapshot(root: &Path) -> Result<Option<IndexHealthSnapshot>, Failure> {
    if super::absent(&root.join(".semctx/semctx.db")) {
        return Ok(None);
    }
    match read_checkpointed_index_health_snapshot(root) {
        Ok(snapshot) => Ok(Some(snapshot)),
        Err(ReadinessError::RepoNotIndexed) => Ok(None),
        Err(ReadinessError::ConfigNotFound) => Err(failure(
            "CONFIG_NOT_FOUND",
            "repository configuration is absent",
        )),
        Err(error) => Err(failure("STORE_ERROR", error)),
    }
}

pub(crate) fn check(root: &Path) -> Result<Value, Failure> {
    let root = semctx_index_publication::canonical_repository_path(root)
        .map_err(|error| failure("CONFIG_INVALID", error))?;
    let workspace = root.join(".semctx");
    if !super::optional_entry(&workspace.join("context-packs"), Metadata::is_dir)
        || ["config.json", "semctx.db", "verification-state.json"]
            .iter()
            .any(|name| !super::optional_entry(&workspace.join(name), Metadata::is_file))
    {
        return Err(failure("CONFIG_INVALID", "invalid workspace entry"));
    }
    let inputs = source_tree::capture(&root).map_err(|error| failure("CONFIG_INVALID", error))?;
    let snapshot = snapshot(&root)?;
    let facts = snapshot
        .as_ref()
        .map(|snapshot| decode_repository_facts(snapshot.clone()))
        .transpose()
        .map_err(|error| failure("STORE_ERROR", error))?;
    let loaded = Model::load(&inputs.versioned);
    let baseline = lifecycle::capture_baseline(&root);
    let (stale_links, anchor_findings, unobservable_links) =
        links::inspect(&loaded, facts.as_ref());
    let dangling = loaded.dangling_references();
    let invalid_ids = loaded.invalid_ids();
    let lifecycle = lifecycle::inspect(&root, &loaded, inputs.active.as_deref(), &baseline)?;
    let lifecycle_errors = lifecycle
        .iter()
        .filter(|item| item["severity"] == "error")
        .count();
    let diagnostics = loaded.diagnostics;
    let diagnostic_errors = diagnostics
        .iter()
        .filter(|item| item["severity"] == "error")
        .count();
    let mut reason_codes = Vec::new();
    if diagnostic_errors > 0 {
        reason_codes.push("SEMANTIC_DSL_INVALID");
    }
    if !loaded.duplicates.is_empty() {
        reason_codes.push("DUPLICATE_SEMANTIC_ID");
    }
    if !invalid_ids.is_empty() {
        reason_codes.push("INVALID_SEMANTIC_ID");
    }
    if !dangling.is_empty() {
        reason_codes.push("DANGLING_SEMANTIC_REFERENCE");
    }
    if !stale_links.is_empty() || unobservable_links > 0 {
        reason_codes.push("STALE_REPOSITORY_LINK");
    }
    for code in ["DURABLE_ANCHOR_IS_TRANSIENT", "DEPRECATED_SYMBOL_ANCHOR"] {
        if anchor_findings
            .iter()
            .any(|finding| finding["code"] == code)
        {
            reason_codes.push(code);
        }
    }
    for code in &REASONS[7..] {
        if lifecycle.iter().any(|finding| finding["code"] == *code) {
            reason_codes.push(code);
        }
    }
    let errors = diagnostic_errors
        + loaded.duplicates.len()
        + invalid_ids.len()
        + dangling.len()
        + stale_links.len()
        + unobservable_links
        + lifecycle_errors;
    let report = json!({
        "schemaVersion":1, "kind":"semantic_check", "ok":errors == 0, "reasonCodes":reason_codes,
        "diagnostics":diagnostics, "duplicateIds":loaded.duplicates, "invalidIds":invalid_ids,
        "danglingReferences":dangling, "staleLinks":stale_links, "lifecycleFindings":lifecycle, "anchorFindings":anchor_findings,
        "graphIndexed":snapshot.is_some(), "counts":{
            "nodes":loaded.nodes.len(), "changes":loaded.changes.len(), "errors":errors,
            "warnings":diagnostics.len() - diagnostic_errors + anchor_findings.len() + lifecycle.len() - lifecycle_errors,
        },
    });
    if source_tree::capture(&root).map_err(|error| failure("CONFIG_INVALID", error))? != inputs
        || self::snapshot(&root)? != snapshot
        || lifecycle::capture_baseline(&root) != baseline
    {
        return Err(failure(
            "GIT_ERROR",
            "semantic inputs changed during inspection",
        ));
    }
    Ok(report)
}

struct Model {
    nodes: Vec<Value>,
    changes: Vec<Value>,
    diagnostics: Vec<Value>,
    duplicates: Vec<String>,
}

impl Model {
    fn invalid_ids(&self) -> Vec<Value> {
        let mut invalid: Vec<_> = self
            .nodes
            .iter()
            .map(|node| (node, string(node, "kind")))
            .chain(self.changes.iter().map(|change| (change, "change")))
            .filter(|(item, kind)| !super::valid_semantic_id(kind, string(item, "id")))
            .map(|(item, kind)| json!({"id":item["id"],"kind":kind}))
            .collect();
        sort_by_fields(&mut invalid, &["id"]);
        invalid
    }

    fn dangling_references(&self) -> Vec<Value> {
        let ids: BTreeSet<_> = self
            .nodes
            .iter()
            .chain(&self.changes)
            .map(|item| string(item, "id"))
            .collect();
        let mut references = Vec::new();
        let mut append = |item: &Value, field: &str, reference: &Value| {
            if !ids.contains(reference.as_str().unwrap_or_default()) {
                references.push(json!({"ownerId":item["id"],"field":field,"ref":reference}));
            }
        };
        for node in &self.nodes {
            for relation in values(node, "relations") {
                append(node, string(relation, "kind"), &relation["to"]);
            }
        }
        for change in &self.changes {
            for (key, field) in [
                ("serves", "serves"),
                ("preserves", "preserves"),
                ("requiresEvidence", "requires_evidence"),
                ("openUnknowns", "unknown"),
            ] {
                for reference in values(change, key) {
                    append(change, field, reference);
                }
            }
        }
        sort_by_fields(&mut references, &["ownerId", "field", "ref"]);
        references
    }

    fn load(sources: &[(String, String)]) -> Self {
        let mut collections: [BTreeMap<String, Value>; 2] = Default::default();
        let mut diagnostics = Vec::new();
        let mut seen = BTreeSet::new();
        let mut duplicates = BTreeSet::new();
        for (file, source) in sources {
            let parsed = parse_semantic_source(source, file);
            diagnostics.extend(values(&parsed, "diagnostics").cloned());
            for (index, item) in values(&parsed["model"], "nodes")
                .map(|item| (0, item))
                .chain(values(&parsed["model"], "changes").map(|item| (1, item)))
            {
                let id = string(item, "id").to_owned();
                if !seen.insert(id.clone()) {
                    duplicates.insert(id.clone());
                }
                collections[index].insert(id, item.clone());
            }
        }
        let [nodes, changes] = collections;
        let ordered = |items: BTreeMap<String, Value>| {
            let mut items: Vec<_> = items.into_values().collect();
            items.sort_by(|left, right| {
                super::compare_semantic_text(string(left, "id"), string(right, "id"))
            });
            items
        };
        let mut duplicates: Vec<_> = duplicates.into_iter().collect();
        duplicates.sort_by(|left, right| super::compare_semantic_text(left, right));
        Self {
            nodes: ordered(nodes),
            changes: ordered(changes),
            diagnostics,
            duplicates,
        }
    }
}

fn sort_by_fields(items: &mut [Value], fields: &[&str]) {
    items.sort_by(|left, right| {
        fields
            .iter()
            .map(|field| super::compare_semantic_text(string(left, field), string(right, field)))
            .find(|order| !order.is_eq())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

fn values<'a>(item: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    item[key].as_array().into_iter().flatten()
}
