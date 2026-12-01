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
    if !fs::symlink_metadata(&workspace).ok()?.is_dir()
        || !absent(&workspace.join("semctx.db"))
        || !absent(&workspace.join("verification-state.json"))
        || !optional_entry(&workspace.join("config.json"), Metadata::is_file)
        || !optional_entry(&workspace.join("context-packs"), Metadata::is_dir)
        || !absent(&workspace.join("working"))
    {
        return None;
    }
    let semantic = workspace.join("semantic");
    if !fs::symlink_metadata(&semantic).ok()?.is_dir() {
        return None;
    }

    let files = authored_files(&semantic)?;
    let mut bytes_remaining = MAX_SOURCE_BYTES;
    let mut identifiers = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for (name, path) in files {
        let report = read_goals(&path, &name, &mut bytes_remaining)?;
        diagnostics.extend(report.diagnostics);
        for id in report.identifiers {
            if identifiers.contains(&id) {
                duplicates.insert(id);
            } else {
                identifiers.insert(id);
            }
        }
    }
    let diagnostic_errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["severity"] == "error")
        .count();
    let warnings = diagnostics.len() - diagnostic_errors;
    let errors = diagnostic_errors + duplicates.len();
    let ok = errors == 0;
    let mut reasons = Vec::new();
    if diagnostic_errors > 0 {
        reasons.push("SEMANTIC_DSL_INVALID");
    }
    if !duplicates.is_empty() {
        reasons.push("DUPLICATE_SEMANTIC_ID");
    }
    let report = json!({
        "schemaVersion": 1,
        "kind": "semantic_check",
        "ok": ok,
        "reasonCodes": reasons,
        "diagnostics": diagnostics,
        "duplicateIds": duplicates,
        "invalidIds": [],
        "danglingReferences": [],
        "staleLinks": [],
        "lifecycleFindings": [],
        "anchorFindings": [],
        "graphIndexed": false,
        "counts": { "nodes": identifiers.len(), "changes": 0, "errors": errors, "warnings": warnings }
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
    (!files.is_empty()).then_some(files)
}

struct GoalDocument {
    identifiers: Vec<String>,
    diagnostics: Vec<Value>,
}

fn read_goals(path: &Path, name: &str, bytes_remaining: &mut u64) -> Option<GoalDocument> {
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
    let identifiers = scanned["blocks"]
        .as_array()?
        .iter()
        .map(goal_identifier)
        .collect::<Option<Vec<_>>>()?;
    Some(GoalDocument {
        identifiers,
        diagnostics,
    })
}

fn goal_identifier(block: &Value) -> Option<String> {
    if block["kind"].as_str()? != "goal" {
        return None;
    }
    let id = block["id"].as_str()?;
    if !valid_goal_id(id) {
        return None;
    }
    let mut has_statement = false;
    for field in block["fields"].as_array()? {
        match field["key"].as_str()? {
            "statement" | "rule" => has_statement = true,
            "status" if field["value"].as_str()? == "declared" => (),
            _ => return None,
        }
    }
    has_statement.then(|| id.to_owned())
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

fn valid_goal_id(id: &str) -> bool {
    let Some(body) = id.strip_prefix("goal.") else {
        return false;
    };
    let lowercase = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let bytes = body.as_bytes();
    bytes.first().copied().is_some_and(lowercase)
        && bytes.last().copied().is_some_and(lowercase)
        && body
            .bytes()
            .all(|byte| lowercase(byte) || matches!(byte, b'.' | b'-'))
}
