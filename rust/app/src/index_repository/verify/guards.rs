use super::super::{EXTRACTOR_TIMEOUT, Failure, coded, extractor};
use semctx_git_observation::{git_object_output, git_object_output_with_stdin};
use semctx_index_publication::canonical_repository_path;
use semctx_observed_diff::{DiffStatus, ParsedDiffChanges, UnscopedReason};
use semctx_typescript_index::{capture_native_analysis_inputs, extract_native_analysis};
use semctx_verify_diff::compute_range_base;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path};

const TREE_CAPTURE_LIMIT: usize = 64 * 1024 * 1024;
const BLOB_SIZE_LIMIT: usize = 16 * 1024 * 1024;

pub(super) fn apply_lost_guards(
    root: &Path,
    config: &Value,
    merge_base: &str,
    head_rows: &Value,
    changes: &ParsedDiffChanges,
    report: &mut Value,
) -> Result<(), Failure> {
    // Even an insertion can detach an authored marker from its declaration.
    // Brand-new files alone cannot remove any existing guards.
    let may_lose_guards = changes
        .files
        .iter()
        .any(|file| file.status != DiffStatus::Added)
        || changes
            .unscoped
            .iter()
            .any(|block| block.reason == UnscopedReason::RenameOnly);
    if !may_lose_guards {
        return Ok(());
    }

    let temp = tempfile::tempdir().map_err(|error| coded("GIT_ERROR", error))?;
    materialize_commit_tree(root, merge_base, temp.path())?;
    if config.get("analysisProfile").and_then(Value::as_str) == Some("public-monorepo-static-v1") {
        let init = git_object_output(temp.path(), &["init", "--template=", "-q"], 64 * 1024)
            .map_err(|error| coded("GIT_ERROR", error))?;
        if !init.status.success() {
            return Err(coded(
                "GIT_ERROR",
                "failed to initialize base snapshot git index",
            ));
        }
        let add = git_object_output(temp.path(), &["add", "-A", "--", "."], 64 * 1024)
            .map_err(|error| coded("GIT_ERROR", error))?;
        if !add.status.success() {
            return Err(coded(
                "GIT_ERROR",
                "failed to register base snapshot tracked files",
            ));
        }
    }
    let base_root = canonical_repository_path(temp.path())?;
    let mut base_config = config.clone();
    base_config["repositoryRoot"] = json!(base_root);
    let request = json!({
        "schemaVersion": 1,
        "operation": "capture",
        "config": base_config,
        "workers": 1,
    });
    let captured = capture_native_analysis_inputs(&mut extractor()?, &request, EXTRACTOR_TIMEOUT)
        .map_err(|error| coded("ANALYSIS_FAILED", error))?;
    let extracted =
        extract_native_analysis(&mut extractor()?, &captured.request, EXTRACTOR_TIMEOUT)
            .map_err(|error| coded("ANALYSIS_FAILED", error))?;
    let base_diff = compute_range_base(changes, &extracted.rows, head_rows, report, config)
        .map_err(|error| coded("INVALID_TASK_INPUT", error))?;
    merge_lost_findings(report, &base_diff, &extracted.rows, head_rows);
    Ok(())
}

fn materialize_commit_tree(repo: &Path, commit: &str, dest: &Path) -> Result<(), Failure> {
    let listing = git_object_output(repo, &["ls-tree", "-r", "-z", commit], TREE_CAPTURE_LIMIT)
        .map_err(|error| coded("GIT_ERROR", error))?;
    if !listing.status.success() {
        return Err(coded("GIT_ERROR", "failed to inspect base commit tree"));
    }
    let mut batch_input = Vec::new();
    let mut entries = Vec::new();
    for record in listing.stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let Some((meta, path)) = parse_tree_record(record)? else {
            continue;
        };
        if path.starts_with(".semctx/") || path == ".semctx" {
            continue;
        }
        batch_input.extend_from_slice(meta.as_bytes());
        batch_input.push(b'\n');
        entries.push(path);
    }
    if entries.is_empty() {
        return Ok(());
    }
    let objects = git_object_output_with_stdin(
        repo,
        &["cat-file", "--batch"],
        batch_input,
        std::time::Duration::from_secs(30),
        TREE_CAPTURE_LIMIT,
    )
    .map_err(|error| coded("GIT_ERROR", error))?;
    if !objects.status.success() {
        return Err(coded("GIT_ERROR", "failed to read base commit blobs"));
    }
    write_batch_blobs(dest, &entries, &objects.stdout)
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn is_safe_tree_segment(part: &str) -> bool {
    if matches!(part, "" | "." | ".." | ".git")
        || part.contains(['\\', ':', '\0', '\u{feff}'])
        || part.chars().any(|ch| ch.is_control())
        || part.ends_with(['.', ' '])
        || is_windows_reserved_name(part)
    {
        return false;
    }
    let mut components = Path::new(part).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn parse_tree_record(record: &[u8]) -> Result<Option<(String, String)>, Failure> {
    let tab = record
        .iter()
        .position(|byte| *byte == b'\t')
        .ok_or_else(|| coded("GIT_ERROR", "malformed git ls-tree record"))?;
    let header = std::str::from_utf8(&record[..tab])
        .map_err(|_| coded("GIT_ERROR", "non-UTF8 git ls-tree header"))?;
    let mut parts = header.split_ascii_whitespace();
    let mode = parts.next().unwrap_or("");
    let kind = parts.next().unwrap_or("");
    let oid = parts.next().unwrap_or("");
    if kind != "blob" || (mode != "100644" && mode != "100755") {
        return Ok(None);
    }
    let path = std::str::from_utf8(&record[tab + 1..])
        .map_err(|_| coded("GIT_ERROR", "non-UTF8 repository path in base tree"))?;
    if path.split('/').any(|part| !is_safe_tree_segment(part)) {
        return Err(coded("GIT_ERROR", format!("unsafe base path: {path}")));
    }
    Ok(Some((oid.to_owned(), path.to_owned())))
}

fn write_batch_blobs(dest: &Path, paths: &[String], stream: &[u8]) -> Result<(), Failure> {
    let canonical_dest = dest
        .canonicalize()
        .map_err(|error| coded("GIT_ERROR", error))?;
    let mut cursor = stream;
    for path in paths {
        let newline = cursor
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or_else(|| coded("GIT_ERROR", "truncated git cat-file header"))?;
        let header = std::str::from_utf8(&cursor[..newline])
            .map_err(|_| coded("GIT_ERROR", "invalid cat-file header"))?;
        cursor = &cursor[newline + 1..];
        let mut fields = header.split_ascii_whitespace();
        let _oid = fields.next();
        let kind = fields.next();
        let size = fields
            .next()
            .and_then(|value| value.parse::<usize>().ok())
            .ok_or_else(|| coded("GIT_ERROR", format!("unexpected cat-file header: {header}")))?;
        if kind != Some("blob") || size > BLOB_SIZE_LIMIT || cursor.len() < size + 1 {
            return Err(coded(
                "GIT_ERROR",
                "blob exceeds limits or stream truncated",
            ));
        }
        let content = &cursor[..size];
        cursor = &cursor[size + 1..];
        let mut out_path = canonical_dest.clone();
        for segment in path.split('/') {
            if !is_safe_tree_segment(segment) {
                return Err(coded("GIT_ERROR", format!("unsafe base path: {path}")));
            }
            out_path.push(segment);
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|error| coded("GIT_ERROR", error))?;
            let canonical_parent = parent
                .canonicalize()
                .map_err(|error| coded("GIT_ERROR", error))?;
            if !canonical_parent.starts_with(&canonical_dest) {
                return Err(coded(
                    "GIT_ERROR",
                    format!("base path escapes staging directory: {path}"),
                ));
            }
        }
        fs::write(&out_path, content).map_err(|error| coded("GIT_ERROR", error))?;
    }
    let _ = cursor.bytes().count();
    Ok(())
}

fn merge_lost_findings(
    report: &mut Value,
    base_report: &Value,
    base_rows: &Value,
    head_rows: &Value,
) {
    if let Some(unknowns) = report["unknowns"].as_array_mut() {
        for detail in base_report["unknowns"].as_array().into_iter().flatten() {
            if !unknowns.contains(detail) {
                unknowns.push(detail.clone());
            }
        }
    }
    let mut seen_nodes: HashSet<(String, String)> = HashSet::new();
    let mut seen_signatures: HashSet<(String, String, String, String)> = HashSet::new();
    let syms = report["changedSymbols"].as_array();
    if let Some(existing) = report["findings"].as_array() {
        for finding in existing {
            let rule = finding["rule"].as_str().unwrap_or("");
            let Some(ids) = finding["nodeIds"].as_array() else {
                continue;
            };
            for id_str in ids.iter().filter_map(Value::as_str) {
                seen_nodes.insert((rule.to_owned(), id_str.to_owned()));
                if let Some(sym) = syms.and_then(|all| all.iter().find(|s| s["id"] == id_str)) {
                    seen_signatures.insert(symbol_key(rule, sym));
                }
            }
        }
    }

    let base_nodes = base_rows["graph"]["nodes"].as_array();
    let Some(base_findings) = base_report["findings"].as_array() else {
        return;
    };
    let mut additions = Vec::new();
    let mut extra_symbol_ids = BTreeSet::new();
    for finding in base_findings {
        let Some(rule) = finding["rule"].as_str() else {
            continue;
        };
        let Some(node_ids) = finding["nodeIds"].as_array() else {
            continue;
        };
        let novel = node_ids.iter().any(|id| {
            let Some(id_str) = id.as_str() else {
                return false;
            };
            if seen_nodes.contains(&(rule.to_owned(), id_str.to_owned())) {
                return false;
            }
            if let Some(node) =
                base_nodes.and_then(|nodes| nodes.iter().find(|n| n["id"] == id_str))
            {
                return !seen_signatures.contains(&symbol_key(rule, node));
            }
            true
        });
        if novel {
            for id in node_ids.iter().filter_map(Value::as_str) {
                extra_symbol_ids.insert(id.to_owned());
            }
            // The original line may now refer to unrelated code or be gone.
            // Retain a file-only anchor for the GitHub adapter.
            let mut lost = finding.clone();
            let files: BTreeSet<_> = finding["locations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|location| location["file"].as_str())
                .collect();
            lost["locations"] = json!(
                files
                    .into_iter()
                    .map(|file| json!({"file":file}))
                    .collect::<Vec<_>>()
            );
            lost["message"] = json!(format!(
                "{} (base guard removed, moved or no longer guarded by this change)",
                finding["message"].as_str().unwrap_or_default()
            ));
            additions.push(lost);
        }
    }
    if let Some(target) = report["findings"].as_array_mut() {
        target.extend(additions);
    }
    if !extra_symbol_ids.is_empty()
        && let Some(base_syms) = base_report["changedSymbols"].as_array()
        && let Some(live_nodes) = head_rows["graph"]["nodes"].as_array()
        && let Some(head_syms) = report["changedSymbols"].as_array_mut()
    {
        let existing_ids: HashSet<String> = head_syms
            .iter()
            .filter_map(|s| s["id"].as_str().map(str::to_owned))
            .collect();
        let surviving: HashSet<_> = live_nodes
            .iter()
            .filter_map(|node| node["id"].as_str())
            .filter(|id| extra_symbol_ids.contains(*id))
            .collect();
        for sym in base_syms {
            if let Some(id) = sym["id"].as_str()
                && surviving.contains(id)
                && !existing_ids.contains(id)
            {
                head_syms.push(sym.clone());
            }
        }
    }
}

fn symbol_key(rule: &str, node: &Value) -> (String, String, String, String) {
    (
        rule.to_owned(),
        node["filePath"]
            .as_str()
            .or_else(|| node["file"].as_str())
            .unwrap_or("")
            .to_owned(),
        node["kind"].as_str().unwrap_or("").to_owned(),
        node["name"].as_str().unwrap_or("").to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tree_record_rejects_windows_traversal_and_reserved_names() {
        let cases = [
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\t..\\..\\escape.txt".as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tC:\\Users\\evil.txt".as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tsrc/foo\\bar.ts".as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tsrc/foo:bar.ts".as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tsrc/CON.ts".as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tsrc/trailing.".as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tsrc/../escape.ts".as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\t.git/config".as_slice(),
        ];
        for record in cases {
            assert!(
                parse_tree_record(record).is_err(),
                "expected rejection for {:?}",
                String::from_utf8_lossy(record)
            );
        }
        let valid = b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tsrc/app/service.ts";
        let parsed = parse_tree_record(valid).expect("valid tree record");
        assert_eq!(
            parsed,
            Some((
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                "src/app/service.ts".to_owned(),
            ))
        );
    }
}
