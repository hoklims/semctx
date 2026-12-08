use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use semantic_dsl_native::scan_semantic_blocks;
use serde_json::{Value, json};

const MAX_SOURCE_BYTES: u64 = 1024 * 1024;

#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) mod general;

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
        || !working_without_active_change(&workspace.join("working"))
    {
        return None;
    }
    let semantic = workspace.join("semantic");
    if !optional_entry(&semantic, Metadata::is_dir)
        || ["changes", "targets"]
            .iter()
            .any(|entry| !optional_entry(&semantic.join(entry), Metadata::is_dir))
    {
        return None;
    }
    let mut files = Vec::new();
    if !absent(&semantic) {
        authored_files(&semantic, "", &mut files)?;
    }
    let mut bytes_remaining = MAX_SOURCE_BYTES;
    let mut declarations = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for (name, path) in files {
        let report = read_authored_document(&path, &name, &mut bytes_remaining)?;
        diagnostics.extend(report.diagnostics);
        for declaration in report.declarations {
            let id = declaration.id.clone();
            if !ids.insert(id.clone()) {
                duplicates.insert(id.clone());
            }
            declarations.insert((id, declaration.kind == "change"), declaration);
        }
    }
    let mut duplicate_ids: Vec<_> = duplicates.into_iter().collect();
    duplicate_ids.sort_by(|left, right| compare_semantic_text(left, right));
    let mut ordered: Vec<_> = declarations.values().collect();
    ordered.sort_by(|left, right| compare_semantic_text(&left.id, &right.id));
    let invalid_ids: Vec<_> = ordered
        .iter()
        .filter(|node| !valid_semantic_id(&node.kind, &node.id))
        .map(|node| json!({"id": node.id, "kind": node.kind}))
        .collect();
    let mut dangling: Vec<_> = ordered
        .iter()
        .flat_map(|node| {
            node.relations
                .iter()
                .map(move |(kind, to)| (node, kind, to))
        })
        .filter(|(_, _, to)| !ids.contains(*to))
        .collect();
    dangling.sort_by(
        |(left, left_kind, left_to), (right, right_kind, right_to)| {
            compare_semantic_text(&left.id, &right.id)
                .then_with(|| compare_semantic_text(left_kind, right_kind))
                .then_with(|| compare_semantic_text(left_to, right_to))
        },
    );
    let dangling_references: Vec<_> = dangling
        .into_iter()
        .map(|(node, kind, to)| json!({"ownerId": node.id, "field": kind, "ref": to}))
        .collect();
    let diagnostic_errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["severity"] == "error")
        .count();
    let active_changes: Vec<_> = ordered
        .iter()
        .filter(|item| item.active_change)
        .map(|item| &item.id)
        .collect();
    let changes = ordered.iter().filter(|item| item.kind == "change").count();
    let warnings = diagnostics.len() - diagnostic_errors + usize::from(!active_changes.is_empty());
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
    let lifecycle_findings = if active_changes.is_empty() {
        Vec::new()
    } else {
        reasons.push("ACTIVE_CHANGE_POINTER_MISSING");
        vec![json!({
            "code": "ACTIVE_CHANGE_POINTER_MISSING",
            "severity": "warning",
            "message": "One or more non-terminal change contracts exist without an active working pointer.",
            "subjectIds": active_changes
        })]
    };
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
        "lifecycleFindings": lifecycle_findings,
        "anchorFindings": [],
        "graphIndexed": false,
        "counts": { "nodes": declarations.len() - changes, "changes": changes, "errors": errors, "warnings": warnings }
    });
    let exit_code = i32::from(!ok);
    serde_json::to_string_pretty(&report)
        .ok()
        .map(|report| (report, exit_code))
}

fn working_without_active_change(directory: &Path) -> bool {
    optional_entry(directory, Metadata::is_dir)
        && absent(&directory.join("active-change.sem"))
        && ["handoff.json", "handoff.md"]
            .iter()
            .all(|entry| optional_entry(&directory.join(entry), Metadata::is_file))
}

fn authored_files(
    directory: &Path,
    prefix: &str,
    files: &mut Vec<(String, PathBuf)>,
) -> Option<()> {
    let mut entries: Vec<_> = fs::read_dir(directory)
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name().into_string().ok()?;
        if !name.bytes().all(ordinary_name_byte) {
            return None;
        }
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            authored_files(&entry.path(), &format!("{prefix}{name}/"), files)?;
        } else if kind.is_file() {
            if name.ends_with(".sem") {
                files.push((format!("{prefix}{name}"), entry.path()));
            }
        } else {
            return None;
        }
    }
    Some(())
}

struct AuthoredDocument {
    declarations: Vec<AuthoredDeclaration>,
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
    let file = format!(".semctx/semantic/{name}");
    let (consumed, mut diagnostics) = malformed_refinements(&lines, &file)?;
    let Value::Object(mut scanned) = scan_semantic_blocks(&lines, &file, &consumed) else {
        return None;
    };
    let Value::Array(scan_diagnostics) = scanned.remove("diagnostics")? else {
        return None;
    };
    diagnostics.extend(scan_diagnostics);
    let declarations = scanned["blocks"]
        .as_array()?
        .iter()
        .map(|block| authored_declaration(block, &file, &mut diagnostics))
        .collect::<Option<Vec<_>>>()?;
    Some(AuthoredDocument {
        declarations,
        diagnostics,
    })
}

struct AuthoredDeclaration {
    id: String,
    kind: String,
    relations: Vec<(String, String)>,
    active_change: bool,
}

fn authored_declaration(
    block: &Value,
    file: &str,
    diagnostics: &mut Vec<Value>,
) -> Option<AuthoredDeclaration> {
    let kind = block["kind"].as_str()?;
    let change = kind == "change";
    let id = block["id"].as_str()?;
    let mut has_statement = false;
    let mut active_change = false;
    let mut seen_target = false;
    let mut seen_level = false;
    let mut relations = Vec::new();
    for field in block["fields"].as_array()? {
        let key = field["key"].as_str()?;
        let value = field["value"].as_str()?;
        match key {
            "statement" | "rule" => has_statement = true,
            "status" if !change && valid_status(value) => (),
            "status" if change => {
                active_change = match value {
                    "active" | "partial" | "blocked" | "stale" => true,
                    "draft" | "verified" | "superseded" => false,
                    _ => return None,
                };
            }
            "provenance" if change && matches!(value, "author" | "agent" | "derived") => (),
            "appliesAtLevel"
                if change && !seen_level && matches!(value, "1" | "2" | "3" | "4" | "5" | "6") =>
            {
                seen_level = true;
            }
            "target" if change => {
                if seen_target {
                    diagnostics.push(source_error(
                        file,
                        field,
                        "CHANGE_TARGET_DUPLICATE",
                        "duplicate target binding",
                    )?);
                } else if let Some(code) = block["targetResult"]["code"].as_str() {
                    diagnostics.push(source_error(
                        file,
                        field,
                        code,
                        block["targetResult"]["message"].as_str()?,
                    )?);
                }
                seen_target = true;
            }
            _ => {
                let relation = if change && key == "unknown" {
                    "unknown"
                } else {
                    relation_kind(key)?
                };
                if change
                    && !matches!(
                        relation,
                        "serves" | "preserves" | "requires_evidence" | "unknown"
                    )
                {
                    return None;
                }
                relations.push((relation.to_owned(), value.to_owned()));
            }
        }
    }
    relations.sort_by(|(left_kind, left), (right_kind, right)| {
        left_kind
            .cmp(right_kind)
            .then_with(|| compare_semantic_text(left, right))
    });
    relations.dedup();
    has_statement.then(|| AuthoredDeclaration {
        id: id.into(),
        kind: kind.into(),
        relations,
        active_change,
    })
}

fn source_error(file: &str, field: &Value, code: &str, message: &str) -> Option<Value> {
    Some(json!({
        "file": file, "line": field["line"].as_u64()?, "column": field["column"].as_u64()?,
        "severity": "error", "code": code, "message": message,
    }))
}

fn malformed_refinements(lines: &[String], file: &str) -> Option<(Vec<usize>, Vec<Value>)> {
    let mut consumed = Vec::new();
    let mut diagnostics = Vec::new();
    let mut cursor = 0;
    while let Some(header) = lines.get(cursor) {
        let start = cursor;
        cursor += 1;
        if !header.starts_with("relation ") {
            continue;
        }
        if !header
            .bytes()
            .all(|byte| (b' '..=b'~').contains(&byte) && !matches!(byte, b'"' | b'\\'))
            || header.split(' ').filter(|token| !token.is_empty()).count() >= 4
        {
            return None;
        }
        while let Some(line) = lines.get(cursor) {
            let starts_block = line
                .split_once(|character: char| {
                    character == '\u{feff}' || character.is_whitespace() && character != '\u{0085}'
                })
                .is_some_and(|(kind, _)| {
                    matches!(
                        kind,
                        "relation"
                            | "goal"
                            | "invariant"
                            | "decision"
                            | "assumption"
                            | "unknown"
                            | "change"
                            | "evidence"
                    )
                });
            if starts_block {
                break;
            }
            if !line.is_ascii() {
                return None;
            }
            cursor += 1;
            if line == "end" {
                break;
            }
        }
        consumed.extend(start..cursor);
        diagnostics.push(json!({
            "file": file, "line": start + 1, "column": 1, "severity": "error",
            "code": "RELATION_MALFORMED_HEADER", "message": "expected relation <id> <kind> source <endpoint>",
        }));
    }
    Some((consumed, diagnostics))
}

pub(crate) fn relation_kind(key: &str) -> Option<&str> {
    match key {
        "requires" => Some("requires_evidence"),
        "serves" | "preserves" | "implements" | "depends_on" | "justifies"
        | "requires_evidence" | "proved_by" | "risks" | "contradicts" | "supersedes" => Some(key),
        _ => None,
    }
}

pub(crate) fn valid_status(value: &str) -> bool {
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

pub(crate) fn compare_semantic_text(left: &str, right: &str) -> Ordering {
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
