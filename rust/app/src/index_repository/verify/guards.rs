use super::super::{Failure, backend, coded};
use semctx_git_observation::{git_object_output, git_object_output_with_stdin};
use semctx_index_publication::canonical_repository_path;
use semctx_observed_diff::{DiffStatus, ParsedDiffChanges, UnscopedReason};
use semctx_verify_diff::compute_range_base;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path};
use std::sync::LazyLock;

const TREE_CAPTURE_LIMIT: usize = 64 * 1024 * 1024;
const BLOB_SIZE_LIMIT: usize = 16 * 1024 * 1024;
// Keep small data files intact even on the large-tree path.
const LARGE_ASSET_BYTES: usize = 16 * 1024;

pub(super) fn apply_lost_guards(
    root: &Path,
    config: &Value,
    merge_base: &str,
    head_rows: &Value,
    changes: &ParsedDiffChanges,
    report: &mut Value,
    removed: &mut super::history::RemovedPaths,
) -> Result<(), Failure> {
    // Even an insertion can detach an authored marker from its declaration.
    // Brand-new files alone cannot remove any existing guards.
    let may_lose_guards = changes
        .files
        .iter()
        .any(|file| file.status != DiffStatus::Added)
        || changes.unscoped.iter().any(|block| {
            matches!(
                block.reason,
                UnscopedReason::RenameOnly | UnscopedReason::EmptyDeleted
            )
        });
    if !may_lose_guards {
        return Ok(());
    }

    let temp = tempfile::tempdir().map_err(|error| coded("GIT_ERROR", error))?;
    let names_only = materialize_commit_tree(root, merge_base, temp.path(), config, changes)?;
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
    #[cfg(feature = "native-analysis-preview")]
    if names_only.is_empty()
        && let Some(base_rows) = semctx_sql_index::migration_preimage(&base_root, &base_config)
            .map_err(|error| coded("ANALYSIS_FAILED", error))?
    {
        let base_diff = compute_range_base(changes, &base_rows, head_rows, report, config)
            .map_err(|error| coded("INVALID_TASK_INPUT", error))?;
        merge_lost_findings(report, &base_diff, &base_rows, head_rows);
        removed.retain_migrations(&base_rows, head_rows);
        return Ok(());
    }
    let request = json!({
        "schemaVersion": 1,
        "operation": "capture",
        "config": base_config,
        "workers": 1,
    });
    #[cfg(feature = "native-analysis-preview")]
    let (captured, extracted) = {
        let engine = backend::pinned().map_err(|error| coded("ANALYSIS_FAILED", error))?;
        let mut check_error = None;
        let result = engine.capture_and_extract_immutable(&request, |captured| {
            if let Err(error) =
                check_excluded_assets(&names_only, &captured.request, &captured.manifest)
            {
                let message = error.to_string();
                check_error = Some(error);
                return Err(message);
            }
            Ok(())
        });
        if let Some(error) = check_error {
            return Err(error);
        }
        result.map_err(|error| coded("ANALYSIS_FAILED", error))?
    };
    #[cfg(not(feature = "native-analysis-preview"))]
    let (captured, extracted) = {
        let captured =
            backend::capture(&request).map_err(|error| coded("ANALYSIS_FAILED", error))?;
        check_excluded_assets(&names_only, &captured.request, &captured.manifest)?;
        let extracted =
            backend::extract(&captured.request).map_err(|error| coded("ANALYSIS_FAILED", error))?;
        (captured, extracted)
    };
    let base_diff = compute_range_base(changes, &extracted.rows, head_rows, report, config)
        .map_err(|error| coded("INVALID_TASK_INPUT", error))?;
    merge_lost_findings(report, &base_diff, &extracted.rows, head_rows);
    removed.retain_analyzed(&captured, &extracted, head_rows);
    Ok(())
}

// Only an otherwise oversized ordinary tree may omit asset contents. Preserve the
// directory layout and candidate ledger. Never trim source, changed paths or
// manifests. The extractor must independently confirm every exclusion below.
fn is_data_asset(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if name == "package.json" || name.starts_with("tsconfig") || name.starts_with("jsconfig") {
        return false;
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(ext, "zip" | "gz" | "b64" | "json" | "jsonl")
        || ext
            .strip_prefix("part")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn check_excluded_assets(
    paths: &BTreeSet<String>,
    request: &Value,
    manifest: &Value,
) -> Result<(), Failure> {
    if paths.is_empty() {
        return Ok(());
    }
    let excluded: HashSet<_> = request["discovery"]["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| {
            c["selectionDecision"] == "excluded" && c["analysisOutcome"] == "not_applicable"
        })
        .filter_map(|c| c["relPath"].as_str())
        .collect();
    let mut inputs = HashSet::new();
    for key in ["files", "configurationInputs"] {
        if key == "configurationInputs" && manifest.get(key).is_none() {
            continue;
        }
        for file in manifest[key]
            .as_array()
            .ok_or_else(|| coded("ANALYSIS_FAILED", "invalid base input ledger"))?
        {
            let path = file["path"]
                .as_str()
                .ok_or_else(|| coded("ANALYSIS_FAILED", "invalid base input path"))?;
            inputs.insert(path.to_lowercase());
        }
    }
    for path in paths {
        if !excluded.contains(path.as_str()) || inputs.contains(&path.to_lowercase()) {
            return Err(coded(
                "GIT_ERROR",
                format!("base analysis requires omitted asset: {path}"),
            ));
        }
    }
    Ok(())
}

fn materialize_commit_tree(
    repo: &Path,
    commit: &str,
    dest: &Path,
    config: &Value,
    changes: &ParsedDiffChanges,
) -> Result<BTreeSet<String>, Failure> {
    let listing = git_object_output(
        repo,
        &["ls-tree", "-r", "-l", "-z", commit],
        TREE_CAPTURE_LIMIT,
    )
    .map_err(|error| coded("GIT_ERROR", error))?;
    if !listing.status.success() {
        return Err(coded("GIT_ERROR", "failed to inspect base commit tree"));
    }
    let mut tree = Vec::new();
    let mut total = 0usize;
    let mut oversized = false;
    for record in listing.stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let Some((oid, path, size)) = parse_tree_record(record)? else {
            continue;
        };
        if path.starts_with(".semctx/") || path == ".semctx" {
            continue;
        }
        // cat-file --batch emits "<oid> blob <size>\n<bytes>\n".
        total = total
            .saturating_add(size)
            .saturating_add(oid.len() + 8 + size.to_string().len());
        oversized |= size > BLOB_SIZE_LIMIT || total >= TREE_CAPTURE_LIMIT;
        tree.push((oid, path, size));
    }
    let ordinary = config["version"] == 2
        && config["selectionMode"] == "globs-v1"
        && config.get("analysisProfile").is_none();
    let changed = super::collect_scope_paths(changes);
    let mut names_only = BTreeSet::new();
    let mut batch_input = Vec::new();
    let mut entries = Vec::new();
    for (oid, path, size) in tree {
        if oversized
            && ordinary
            && size >= LARGE_ASSET_BYTES
            && is_data_asset(&path)
            && !changed.contains(&path)
        {
            names_only.insert(path);
            continue;
        }
        if size > BLOB_SIZE_LIMIT {
            return Err(coded(
                "GIT_ERROR",
                format!("base blob exceeds capture limit: {path}"),
            ));
        }
        batch_input.extend_from_slice(oid.as_bytes());
        batch_input.push(b'\n');
        entries.push((oid, path, size));
    }
    let canonical_dest = dest
        .canonicalize()
        .map_err(|error| coded("GIT_ERROR", error))?;
    for path in &names_only {
        write_base_file(&canonical_dest, path, &[])?;
    }
    if entries.is_empty() {
        return Ok(names_only);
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
    let omitted_names = names_only
        .iter()
        .filter_map(|path| path.rsplit('/').next())
        .map(str::to_lowercase)
        .collect();
    write_batch_blobs(&canonical_dest, &entries, &objects.stdout, &omitted_names)?;
    Ok(names_only)
}

// A wildcard may supply a suffix, a full filename or a nested path. A
// literal suffix after the final star must still match the resulting name.
fn check_mapping(names: &HashSet<String>, target: &str) -> Result<(), Failure> {
    let target = target.to_lowercase().replace('\\', "/");
    let basename = target.rsplit('/').next().unwrap_or(&target);
    let matched = if let Some((_, suffix)) = basename.rsplit_once('*') {
        names
            .iter()
            .filter(|name| name.ends_with(".json") && name.ends_with(suffix))
            .min()
    } else {
        names.get(basename)
    };
    if let Some(name) = matched {
        return Err(coded(
            "GIT_ERROR",
            format!("base mapping could require omitted input: {name}"),
        ));
    }
    Ok(())
}

fn forwards_filename(pattern: &str) -> bool {
    pattern == "*" || pattern.strip_suffix("/*").is_some_and(|p| !p.contains('*'))
}

fn check_mapping_values(
    names: &HashSet<String>,
    value: &Value,
    incoming_filename: bool,
) -> Result<(), Failure> {
    match value {
        // A mapping like "./locales/*" => "./src/locales/*" carries the
        // imported basename unchanged. The retained module scan checks it.
        Value::String(target) if incoming_filename && forwards_filename(target) => Ok(()),
        Value::String(target) => check_mapping(names, target),
        Value::Array(values) => values
            .iter()
            .try_for_each(|v| check_mapping_values(names, v, incoming_filename)),
        Value::Object(map) => map.iter().try_for_each(|(key, v)| {
            check_mapping_values(
                names,
                v,
                if key.contains('*') {
                    forwards_filename(key)
                } else {
                    incoming_filename
                },
            )
        }),
        _ => Ok(()),
    }
}

// The compiler follows references and JSON modules even from dependencies
// outside the discovery ledger. Scan all retained blobs, including unselected
// dependencies. A basename match is deliberately conservative across directories.
fn check_indirect_references(
    names: &HashSet<String>,
    path: &str,
    bytes: &[u8],
) -> Result<(), Failure> {
    static DIRECTIVE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(
            r#"(?i)///\s*<reference\s+[^>\r\n]*?\bpath\s*=\s*(?:"([^"\r\n]+)"|'([^'\r\n]+)')"#,
        )
        .expect("static reference pattern")
    });
    let check = |target: &str| {
        if target
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|n| names.contains(&n.to_lowercase()))
        {
            return Err(coded(
                "GIT_ERROR",
                format!("base reference requires omitted asset: {target}"),
            ));
        }
        Ok(())
    };
    for fields in DIRECTIVE.captures_iter(bytes) {
        let (_, [target]) = fields.extract();
        let target = std::str::from_utf8(target).map_err(|error| coded("GIT_ERROR", error))?;
        check(target)?;
    }

    // Include re-exports, side-effect imports, dynamic imports and require().
    // Match comments between tokens, and decode escapes before comparing names.
    const QUOTED: &str =
        r#"(?:"((?:[^"\\\r\n]|\\.)*)"|'((?:[^'\\\r\n]|\\.)*)'|\x60((?:[^\x60\\]|\\.)*)\x60)"#;
    static MODULES: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        let gap = r"(?:\s|\uFEFF|//[^\r\n\u2028\u2029]*|/\*.*?\*/)*";
        regex::bytes::Regex::new(&format!(
            r"(?s)\b(?:from|import|(?:import|require){gap}\(){gap}{QUOTED}"
        ))
        .expect("static module specifier pattern")
    });
    static SETTINGS: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(QUOTED).expect("static configuration string pattern")
    });
    static ESCAPES: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?s)\\(?:u\{([a-fA-F0-9]+)\}|u([a-fA-F0-9]{4})|x([a-fA-F0-9]{2})|\r\n|.)",
        )
        .expect("static module escape pattern")
    });
    // The import itself can be an alias. Include package targets and paths
    // inherited from JSON configuration with an arbitrary filename.
    let filename = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let settings = filename == "package.json"
        || ((filename.ends_with(".json") || filename.ends_with(".jsonc"))
            && (filename.starts_with("tsconfig")
                || filename.starts_with("jsconfig")
                || bytes
                    .windows(b"compilerOptions".len())
                    .any(|s| s == b"compilerOptions")));
    // Only the values of resolver fields are targets. Package files lists,
    // script arguments and path alias keys can contain unrelated globs.
    if settings && let Ok(json) = serde_json::from_slice::<Value>(bytes) {
        check_mapping_values(names, &json["compilerOptions"]["paths"], false)?;
        check_mapping_values(names, &json["extends"], false)?;
        if filename == "package.json" {
            for key in [
                "exports",
                "imports",
                "main",
                "types",
                "typings",
                "typesVersions",
                "module",
                "browser",
            ] {
                check_mapping_values(names, &json[key], false)?;
            }
        }
        return Ok(());
    }
    // JSON with comments can still be valid compiler configuration. Retain
    // the conservative string check when strict JSON decoding is unavailable.
    let literals = if settings { &SETTINGS } else { &MODULES };
    for fields in literals.captures_iter(bytes) {
        let (_, [raw]) = fields.extract();
        let literal = std::str::from_utf8(raw).map_err(|error| coded("GIT_ERROR", error))?;
        let decoded = ESCAPES.replace_all(literal, |m: &regex::Captures<'_>| {
            if let Some(hex) = m.iter().skip(1).flatten().next() {
                u32::from_str_radix(hex.as_str(), 16)
                    .ok()
                    .and_then(char::from_u32)
                    .unwrap_or(char::REPLACEMENT_CHARACTER)
                    .to_string()
            } else {
                m[0][1..]
                    .trim_matches(['\n', '\r', '\u{2028}', '\u{2029}'])
                    .to_owned()
            }
        });
        if settings {
            check_mapping(names, &decoded)?;
        } else {
            check(&decoded)?;
        }
    }
    Ok(())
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

fn parse_tree_record(record: &[u8]) -> Result<Option<(String, String, usize)>, Failure> {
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
    let size = parts
        .next()
        .and_then(|n| n.parse::<usize>().ok())
        .ok_or_else(|| coded("GIT_ERROR", "missing base blob size"))?;
    Ok(Some((oid.to_owned(), path.to_owned(), size)))
}

fn write_batch_blobs(
    canonical_dest: &Path,
    entries: &[(String, String, usize)],
    stream: &[u8],
    omitted_names: &HashSet<String>,
) -> Result<(), Failure> {
    let mut cursor = stream;
    for (oid, path, expected) in entries {
        let newline = cursor
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or_else(|| coded("GIT_ERROR", "truncated git cat-file header"))?;
        let header = std::str::from_utf8(&cursor[..newline])
            .map_err(|_| coded("GIT_ERROR", "invalid cat-file header"))?;
        cursor = &cursor[newline + 1..];
        let mut fields = header.split_ascii_whitespace();
        let actual_oid = fields.next();
        let kind = fields.next();
        let size = fields
            .next()
            .and_then(|value| value.parse::<usize>().ok())
            .ok_or_else(|| coded("GIT_ERROR", format!("unexpected cat-file header: {header}")))?;
        if actual_oid != Some(oid.as_str())
            || kind != Some("blob")
            || size != *expected
            || size > BLOB_SIZE_LIMIT
            || cursor.get(size) != Some(&b'\n')
            || fields.next().is_some()
        {
            return Err(coded(
                "GIT_ERROR",
                "base blob identity, size or byte framing mismatch",
            ));
        }
        let content = &cursor[..size];
        cursor = &cursor[size + 1..];
        if !omitted_names.is_empty() {
            check_indirect_references(omitted_names, path, content)?;
        }
        write_base_file(canonical_dest, path, content)?;
    }
    if !cursor.is_empty() {
        return Err(coded("GIT_ERROR", "unexpected extra base blobs"));
    }
    Ok(())
}

fn write_base_file(canonical_dest: &Path, path: &str, content: &[u8]) -> Result<(), Failure> {
    let mut out_path = canonical_dest.to_owned();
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
        if !canonical_parent.starts_with(canonical_dest) {
            return Err(coded(
                "GIT_ERROR",
                format!("base path escapes staging directory: {path}"),
            ));
        }
    }
    fs::File::create_new(&out_path)
        .and_then(|mut file| file.write_all(content))
        .map_err(|error| coded("GIT_ERROR", error))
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
    fn computed_json_aliases_check_targets_instead_of_packaging_globs() {
        let names = HashSet::from(["prefix-runtime.json".to_owned()]);
        // A TypeScript test named after a config is still executable source.
        check_indirect_references(
            &names,
            "test/tsconfig-paths.test.ts",
            br#"const paths = {"@r/*":["./src/*"]};"#,
        )
        .unwrap();
        assert!(
            check_indirect_references(
                &names,
                "test/tsconfig-paths.test.ts",
                br#"import value from './prefix-runtime.json';"#
            )
            .is_err()
        );
        let mapping = br#"{"compilerOptions":{"paths":{"@data/*":["./data/prefix-*"]}}}"#;
        assert!(check_indirect_references(&names, "tsconfig.json", mapping).is_err());
        let package = br#"{"files":["dist/*.json"],"exports":{"./*":"./lib/*.js"}}"#;
        check_indirect_references(&names, "package.json", package).unwrap();
        let package = br#"{"exports":{"./*":{"default":"./data/prefix-*"}}}"#;
        assert!(check_indirect_references(&names, "package.json", package).is_err());
        let package = br#"{"exports":{"./locales/*":{"default":"./src/locales/*"}}}"#;
        check_indirect_references(&names, "package.json", package).unwrap();
        let package = br#"{"exports":{"./locales/pre*":{"default":"./src/locales/*"}}}"#;
        assert!(check_indirect_references(&names, "package.json", package).is_err());
    }

    #[test]
    fn omitted_json_must_not_feed_the_module_resolver() {
        let names = HashSet::from(["runtime.json".to_owned()]);
        for source in [
            "import data from '../assets/runtime.json';",
            "export { default as data } from /* unselected dependency */ './runtime.json';",
            "const viaRequire = require( /* cjs */ './Runtime.json');",
            "const viaImport = import(\n \x60./runtime.json\x60);",
            r#"import "./runti\u006de.json";"#,
            "type T = import('./runtime.json');",
        ] {
            assert!(
                check_indirect_references(&names, "src/index.ts", source.as_bytes()).is_err(),
                "{source}"
            );
        }
        check_indirect_references(&names, "src/index.ts", b"import data from './other.json';")
            .unwrap();
        for (path, source) in [
            ("package.json", r#"{"exports":"./runtime.json"}"#),
            (
                "config/base.json",
                r#"{"compilerOptions":{"paths":{"@data":["./runtime.json"]}}}"#,
            ),
            (
                "tsconfig.json",
                r#"{"compilerOptions":{"paths":{"@data/*":["./*.json"]}}}"#,
            ),
        ] {
            assert!(
                check_indirect_references(&names, path, source.as_bytes()).is_err(),
                "{source}"
            );
        }
    }

    #[test]
    fn asset_omission_requires_an_exclusion_and_no_consumed_input() {
        let paths = BTreeSet::from(["large.json".to_owned()]);
        let excluded = json!({"discovery":{"candidates":[{
            "relPath":"large.json","selectionDecision":"excluded","analysisOutcome":"not_applicable"
        }]}});
        let empty = json!({"files":[]});
        check_excluded_assets(&paths, &excluded, &empty).unwrap();
        for key in ["files", "configurationInputs"] {
            let mut manifest = empty.clone();
            manifest[key] = json!([{"path":"Large.json"}]);
            assert!(check_excluded_assets(&paths, &excluded, &manifest).is_err());
        }
        assert!(check_excluded_assets(&paths, &json!({}), &empty).is_err());
        let mut selected = excluded.clone();
        selected["discovery"]["candidates"][0]["selectionDecision"] = json!("selected");
        assert!(check_excluded_assets(&paths, &selected, &empty).is_err());
        for name in [
            "file.rs",
            "package.json",
            "TSConfig.build.json",
            "service.ts",
            "data.sql",
            "file.md",
        ] {
            assert!(!is_data_asset(name));
        }
        let names = HashSet::from(["large.json".to_owned()]);
        assert!(
            check_indirect_references(&names, "file.ts", b"/// <reference path='../large.json' />")
                .is_err()
        );
        assert!(
            check_indirect_references(&names, "file.ts", b"/// <reference path='./types.d.ts' />")
                .is_ok()
        );
    }

    #[test]
    fn missing_size_and_inconsistent_git_batch_output_are_refused() {
        assert!(
            parse_tree_record(b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\tsrc/app.ts")
                .is_err()
        );
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().canonicalize().unwrap();
        let planned = vec![("abc".to_owned(), "name".to_owned(), 1)];
        for bytes in [
            b"abc blob 1\nX".as_slice(),
            b"def blob 1\nX\n",
            b"abc blob 2\nXX\n",
            b"abc blob 1\nX!",
        ] {
            assert!(write_batch_blobs(&dest, &planned, bytes, &HashSet::new()).is_err());
            assert!(!dest.join("name").exists());
        }
        write_batch_blobs(&dest, &planned, b"abc blob 1\nX\n", &HashSet::new()).unwrap();
        assert_eq!(fs::read(dest.join("name")).unwrap(), b"X");
    }

    #[test]
    fn parse_tree_record_rejects_windows_traversal_and_reserved_names() {
        let cases = [
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa    120\t..\\..\\escape.txt"
                .as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa    120\tC:\\Users\\evil.txt"
                .as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa    120\tsrc/foo\\bar.ts"
                .as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa    120\tsrc/foo:bar.ts"
                .as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa    120\tsrc/CON.ts".as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa    120\tsrc/trailing."
                .as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa    120\tsrc/../escape.ts"
                .as_slice(),
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa    120\t.git/config".as_slice(),
        ];
        for record in cases {
            assert!(
                parse_tree_record(record).is_err(),
                "expected rejection for {:?}",
                String::from_utf8_lossy(record)
            );
        }
        let valid =
            b"100644 blob aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa    120\tsrc/app/service.ts";
        let parsed = parse_tree_record(valid).expect("valid tree record");
        assert_eq!(
            parsed,
            Some((
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                "src/app/service.ts".to_owned(),
                120,
            ))
        );
    }
}
