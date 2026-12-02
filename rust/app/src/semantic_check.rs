use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use semantic_dsl_native::scan_semantic_blocks;
use serde_json::{Value, json};

const MAX_SOURCE_BYTES: u64 = 1024 * 1024;

pub(crate) fn simple_check(args: &[OsString]) -> Option<(String, i32)> {
    let root = match args {
        [semantic, check, format]
            if semantic == "semantic" && check == "check" && format == "--json" =>
        {
            Path::new(".")
        }
        [semantic, check, format, root_flag, root]
            if semantic == "semantic"
                && check == "check"
                && format == "--json"
                && root_flag == "--root" =>
        {
            let root = root.to_str()?;
            if root.is_empty()
                || matches!(root, "." | "..")
                || root.starts_with('-')
                || !root.bytes().all(ordinary_name_byte)
            {
                return None;
            }
            Path::new(root)
        }
        _ => return None,
    };

    check_at(root)
}

pub(crate) fn check_at(root: &Path) -> Option<(String, i32)> {
    let workspace = root.join(".semctx");
    if !fs::metadata(root).ok()?.is_dir()
        || !optional_entry(&workspace, Metadata::is_dir)
        || !absent(&workspace.join("semctx.db"))
        || !absent(&workspace.join("verification-state.json"))
        || !optional_entry(&workspace.join("config.json"), Metadata::is_file)
        || !optional_entry(&workspace.join("context-packs"), Metadata::is_dir)
        || !absent(&workspace.join("working"))
    {
        return None;
    }
    let semantic = workspace.join("semantic");
    let files = if absent(&semantic) {
        BTreeMap::new()
    } else {
        if !fs::symlink_metadata(&semantic).ok()?.is_dir() {
            return None;
        }
        authored_files(&semantic)?
    };
    let mut bytes_remaining = MAX_SOURCE_BYTES;
    let mut nodes = BTreeMap::new();
    let mut duplicates = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for (name, path) in files {
        let report = read_authored_document(&path, &name, &mut bytes_remaining)?;
        diagnostics.extend(report.diagnostics);
        for node in report.nodes {
            let id = node.id.clone();
            if nodes.insert(id.clone(), node).is_some() {
                duplicates.insert(id);
            }
        }
    }
    let mut duplicate_ids: Vec<_> = duplicates.into_iter().collect();
    duplicate_ids.sort_by(|left, right| compare_semantic_text(left, right));
    let mut ordered_nodes: Vec<_> = nodes.values().collect();
    ordered_nodes.sort_by(|left, right| compare_semantic_text(&left.id, &right.id));
    let invalid_ids: Vec<_> = ordered_nodes
        .iter()
        .filter(|node| !valid_semantic_id(&node.kind, &node.id))
        .map(|node| json!({"id": node.id, "kind": node.kind}))
        .collect();
    let dangling_references: Vec<_> = ordered_nodes
        .iter()
        .flat_map(|node| {
            node.relations
                .iter()
                .map(move |(kind, to)| (node, kind, to))
        })
        .filter(|(_, _, to)| !nodes.contains_key(*to))
        .map(|(node, kind, to)| json!({"ownerId": node.id, "field": kind, "ref": to}))
        .collect();
    let diagnostic_errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["severity"] == "error")
        .count();
    let warnings = diagnostics.len() - diagnostic_errors;
    let errors =
        diagnostic_errors + duplicate_ids.len() + invalid_ids.len() + dangling_references.len();
    let ok = errors == 0;
    let mut reasons = Vec::new();
    if diagnostic_errors > 0 {
        reasons.push("SEMANTIC_DSL_INVALID");
    }
    if !duplicate_ids.is_empty() {
        reasons.push("DUPLICATE_SEMANTIC_ID");
    }
    if !invalid_ids.is_empty() {
        reasons.push("INVALID_SEMANTIC_ID");
    }
    if !dangling_references.is_empty() {
        reasons.push("DANGLING_SEMANTIC_REFERENCE");
    }
    let report = json!({
        "schemaVersion": 1,
        "kind": "semantic_check",
        "ok": ok,
        "reasonCodes": reasons,
        "diagnostics": diagnostics,
        "duplicateIds": duplicate_ids,
        "invalidIds": invalid_ids,
        "danglingReferences": dangling_references,
        "staleLinks": [],
        "lifecycleFindings": [],
        "anchorFindings": [],
        "graphIndexed": false,
        "counts": { "nodes": nodes.len(), "changes": 0, "errors": errors, "warnings": warnings }
    });
    let exit_code = i32::from(!ok);
    serde_json::to_string_pretty(&report)
        .ok()
        .map(|report| (report, exit_code))
}

fn authored_files(directory: &Path) -> Option<BTreeMap<String, PathBuf>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(directory).ok()? {
        let source = entry.ok()?;
        let name = source.file_name().into_string().ok()?;
        if !name.ends_with(".sem")
            || !name.bytes().all(ordinary_name_byte)
            || !source.file_type().ok()?.is_file()
        {
            return None;
        }
        files.insert(name, source.path());
    }
    Some(files)
}

struct AuthoredDocument {
    nodes: Vec<AuthoredNode>,
    diagnostics: Vec<Value>,
}

fn read_authored_document(
    path: &Path,
    name: &str,
    bytes_remaining: &mut u64,
) -> Option<AuthoredDocument> {
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(*bytes_remaining + 1)
        .read_to_string(&mut text)
        .ok()?;
    *bytes_remaining = bytes_remaining.checked_sub(text.len() as u64)?;
    let lines: Vec<_> = text.lines().map(String::from).collect();
    if lines.iter().any(|line| line.starts_with("relation ")) {
        return None;
    }

    let Value::Object(mut scanned) =
        scan_semantic_blocks(&lines, &format!(".semctx/semantic/{name}"), &[])
    else {
        return None;
    };
    let Value::Array(diagnostics) = scanned.remove("diagnostics")? else {
        return None;
    };
    let nodes = scanned["blocks"]
        .as_array()?
        .iter()
        .map(authored_node)
        .collect::<Option<Vec<_>>>()?;
    Some(AuthoredDocument { nodes, diagnostics })
}

struct AuthoredNode {
    id: String,
    kind: String,
    relations: Vec<(String, String)>,
}

fn authored_node(block: &Value) -> Option<AuthoredNode> {
    let kind = block["kind"].as_str()?;
    if kind == "change" {
        return None;
    }
    let id = block["id"].as_str()?;
    let mut has_statement = false;
    let mut relations = Vec::new();
    for field in block["fields"].as_array()? {
        let key = field["key"].as_str()?;
        let value = field["value"].as_str()?;
        match key {
            "statement" | "rule" => has_statement = true,
            "status" if valid_status(value) => (),
            _ => relations.push((relation_kind(key)?.to_owned(), value.to_owned())),
        }
    }
    relations.sort_by(|(left_kind, left), (right_kind, right)| {
        left_kind
            .cmp(right_kind)
            .then_with(|| compare_semantic_text(left, right))
    });
    relations.dedup();
    has_statement.then(|| AuthoredNode {
        id: id.into(),
        kind: kind.into(),
        relations,
    })
}

fn relation_kind(key: &str) -> Option<&str> {
    match key {
        "requires" => Some("requires_evidence"),
        "serves" | "preserves" | "implements" | "depends_on" | "justifies"
        | "requires_evidence" | "proved_by" | "risks" | "contradicts" | "supersedes" => Some(key),
        _ => None,
    }
}

fn valid_status(value: &str) -> bool {
    matches!(
        value,
        "declared"
            | "proposed"
            | "assumed"
            | "tested"
            | "statically_verified"
            | "runtime_verified"
            | "contradicted"
            | "stale"
    )
}

fn compare_semantic_text(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(error) if error.kind() == ErrorKind::NotFound)
}

fn optional_entry(path: &Path, is_expected: fn(&Metadata) -> bool) -> bool {
    match fs::symlink_metadata(path) {
        Err(error) => error.kind() == ErrorKind::NotFound,
        Ok(metadata) => is_expected(&metadata),
    }
}

fn ordinary_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

fn valid_semantic_id(kind: &str, id: &str) -> bool {
    let Some((prefix, body)) = id.split_once('.') else {
        return false;
    };
    if prefix != kind && !(kind == "evidence" && prefix == "proof") {
        return false;
    }
    let lowercase = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = body.as_bytes();
    bytes.first().copied().is_some_and(lowercase)
        && bytes.last().copied().is_some_and(lowercase)
        && body
            .bytes()
            .all(|byte| lowercase(byte) || matches!(byte, b'.' | b'-'))
}
