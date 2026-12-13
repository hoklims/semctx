//! Physical inventory shared by mixed ordinary and navigation-only capture.
//! Caller intent determines the limits and the compiler request identity.
use super::*;
use std::collections::BTreeSet;

const BYTES: usize = 32 * 1024 * 1024;
pub(crate) fn retain_mixed(
    root: &Path,
    config: &Value,
    discovery: &Value,
    sensitive: bool,
    partial: bool,
) -> Result<CapturedSources, String> {
    if config["version"] != 2
        || config["selectionMode"] != "globs-v1"
        || config.get("analysisProfile").is_some()
    {
        return Err("mixed indexing requires ordinary version 2 globs".into());
    }
    let candidates = discovery["candidates"]
        .as_array()
        .ok_or("missing native candidates")?;
    if candidates.len() > if partial { 20_000 } else { MAX_ENTRIES } {
        return Err("mixed inventory exceeds discovery bound".into());
    }
    if !partial {
        retained::check_layout(root, candidates, true)?;
    }
    let mut subjects = BTreeMap::new();
    let mut inputs = BTreeSet::new();
    let mut known = BTreeSet::new();
    for row in candidates {
        let path = crate::text(row, "relPath")?;
        retained::check_relative(path)?;
        if !known.insert(path) {
            return Err("duplicate native candidate".into());
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        if compiler_configuration(name) && name != "node_modules"
            || name == "pyproject.toml" && config["languages"]["python"] == "on"
            || name == "Cargo.toml" && config["languages"]["rust"] == "on"
        {
            inputs.insert(path);
        }
        if row["selectionDecision"] == "selected" {
            if row["reason"] != "SELECTED" || row.get("analysisOutcome").is_some() {
                return Err(format!("unsupported mixed selection: {path}"));
            }
            subjects.insert(path, crate::text(row, "language")?);
        } else if row["selectionDecision"] != "excluded"
            || row["analysisOutcome"] != "not_applicable"
        {
            return Err(format!("unsupported exclusion: {path}"));
        } else if !partial
            && (matches!(row["language"].as_str(), Some("typescript" | "javascript"))
                || inputs.contains(path) && row["reason"] == "EXCLUDE_MATCH")
        {
            return Err(format!("outside captured compiler scope: {path}"));
        }
    }
    for p in discovery["dependencies"]
        .as_array()
        .ok_or("missing resolution inputs")?
    {
        let path = p.as_str().ok_or("invalid dependency path")?;
        if !known.contains(path) {
            return Err(format!("dependency outside captured inventory: {path}"));
        }
        inputs.insert(path);
    }
    let mut tree = CapturedTree::default();
    let rust_enabled = cfg!(feature = "partial-rust") && config["languages"]["rust"] == "on";
    let limit = if !partial {
        MAX_CAPTURE_BYTES
    } else if rust_enabled && subjects.values().any(|&lang| lang == "rust") {
        40 * 1024 * 1024
    } else {
        BYTES
    };
    if subjects.is_empty() {
        return Err("empty mixed discovery".into());
    }
    for file in discovery["files"]
        .as_array()
        .ok_or("missing partial files")?
    {
        let path = crate::text(file, "relPath")?;
        let lang = subjects.remove(path).ok_or("unexpected selected source")?;
        let role = crate::text(file, "role")?;
        let full = root.join(path);
        let source = limited_file(
            root,
            &full,
            if partial {
                BYTES as u64
            } else {
                MAX_FILE_BYTES
            },
        )?;
        if file["language"] != lang || file["content"] != source {
            return Err(format!("mixed source changed: {path}"));
        }
        tree.bytes += source.len();
        if tree.bytes > limit {
            return Err("mixed source capture exceeds configured size limit".into());
        }
        let absolute = path_text(&full)?.replace('\\', "/");
        match (lang, role) {
            ("typescript" | "javascript", "source" | "test") => {
                if role == "test" {
                    tree.roles.insert(path.to_owned(), "test");
                }
                tree.files.insert(absolute, source);
            }
            ("markdown", "document") | ("sql", "migration") | ("python", "source" | "test") => {}
            ("rust", "source" | "test") if rust_enabled && path.ends_with(".rs") => {}
            _ => {
                return Err(format!(
                    "mixed language or role unavailable: {path} ({lang}/{role})"
                ));
            }
        }
    }
    if !subjects.is_empty() {
        return Err("incomplete mixed discovery".into());
    }
    for path in inputs {
        let full = root.join(path);
        let source = limited_file(root, &full, MAX_FILE_BYTES)?;
        tree.bytes += source.len();
        if tree.bytes > limit {
            return Err("mixed compiler capture exceeds configured size limit".into());
        }
        tree.compiler_inputs
            .insert(path_text(&full)?.replace('\\', "/"), source);
    }
    let mut result = finish_capture(root.into(), config.clone(), sensitive, tree, true)?;
    result.id = if partial {
        "native-partial-preview"
    } else {
        "native-mixed-preview"
    };
    Ok(result)
}
