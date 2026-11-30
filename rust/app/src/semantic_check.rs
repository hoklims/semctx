use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::Path;

use semantic_dsl_native::scan_semantic_blocks;
use serde_json::json;

const MAX_DOCUMENT_BYTES: u64 = 1024 * 1024;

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

    let mut entries = fs::read_dir(semantic).ok()?;
    let source = entries.next()?.ok()?;
    if entries.next().is_some() || !source.file_type().ok()?.is_file() {
        return None;
    }
    let name = source.file_name();
    let name = name.to_str()?;
    if !name.ends_with(".sem") || !name.bytes().all(ordinary_name_byte) {
        return None;
    }
    let mut text = String::new();
    File::open(source.path())
        .ok()?
        .take(MAX_DOCUMENT_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > MAX_DOCUMENT_BYTES {
        return None;
    }
    let lines: Vec<_> = text.lines().map(String::from).collect();
    if lines.iter().any(|line| line.starts_with("relation ")) {
        return None;
    }

    let scanned = scan_semantic_blocks(&lines, &format!(".semctx/semantic/{name}"), &[]);
    let blocks = scanned["blocks"].as_array()?;
    let diagnostics = scanned["diagnostics"].as_array()?;
    let mut identifiers = HashSet::new();
    for block in blocks {
        if block["kind"].as_str()? != "goal" {
            return None;
        }
        let id = block["id"].as_str()?;
        if !valid_goal_id(id) || !identifiers.insert(id) {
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
        if !has_statement {
            return None;
        }
    }
    let errors = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic["severity"] == "error")
        .count();
    let warnings = diagnostics.len() - errors;
    let ok = errors == 0;
    let reasons = if ok {
        Vec::new()
    } else {
        vec!["SEMANTIC_DSL_INVALID"]
    };
    let report = json!({
        "schemaVersion": 1,
        "kind": "semantic_check",
        "ok": ok,
        "reasonCodes": reasons,
        "diagnostics": diagnostics,
        "duplicateIds": [],
        "invalidIds": [],
        "danglingReferences": [],
        "staleLinks": [],
        "lifecycleFindings": [],
        "anchorFindings": [],
        "graphIndexed": false,
        "counts": { "nodes": blocks.len(), "changes": 0, "errors": errors, "warnings": warnings }
    });
    let exit_code = i32::from(!ok);
    serde_json::to_string_pretty(&report)
        .ok()
        .map(|report| (report, exit_code))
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
