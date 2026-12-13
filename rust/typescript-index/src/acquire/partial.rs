//! Explicit non-certifying capture. Declarations and resolver inputs are
//! retained without promoting them to executable TypeScript subjects.
use super::*;
use std::collections::BTreeSet;

const BYTES: usize = 32 * 1024 * 1024;
pub(crate) fn retain_partial(
    root: &Path,
    config: &Value,
    discovery: &Value,
    sensitive: bool,
) -> Result<CapturedSources, String> {
    if config["version"] != 2
        || config["selectionMode"] != "globs-v1"
        || config.get("analysisProfile").is_some()
    {
        return Err("partial indexing requires ordinary version 2 globs".into());
    }
    let candidates = discovery["candidates"]
        .as_array()
        .ok_or("missing native candidates")?;
    if candidates.len() > 20_000 {
        return Err("partial inventory exceeds discovery bound".into());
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
                return Err(format!("unsupported partial selection: {path}"));
            }
            subjects.insert(path, crate::text(row, "language")?);
        } else if row["selectionDecision"] != "excluded"
            || row["analysisOutcome"] != "not_applicable"
        {
            return Err(format!("unsupported exclusion: {path}"));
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
    let limit = if rust_enabled && subjects.values().any(|&lang| lang == "rust") {
        40 * 1024 * 1024
    } else {
        BYTES
    };
    if subjects.is_empty() {
        return Err("empty partial discovery".into());
    }
    for file in discovery["files"]
        .as_array()
        .ok_or("missing partial files")?
    {
        let path = crate::text(file, "relPath")?;
        let lang = subjects.remove(path).ok_or("unexpected selected source")?;
        let role = crate::text(file, "role")?;
        let full = root.join(path);
        let source = limited_file(root, &full, BYTES as u64)?;
        if file["language"] != lang || file["content"] != source {
            return Err(format!("partial source changed: {path}"));
        }
        tree.bytes += source.len();
        if tree.bytes > limit {
            return Err("partial source capture exceeds configured size limit".into());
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
                    "partial language or role unavailable: {path} ({lang}/{role})"
                ));
            }
        }
    }
    if !subjects.is_empty() {
        return Err("incomplete partial discovery".into());
    }
    for path in inputs {
        let full = root.join(path);
        let source = limited_file(root, &full, MAX_FILE_BYTES)?;
        tree.bytes += source.len();
        if tree.bytes > limit {
            return Err("partial compiler capture exceeds configured size limit".into());
        }
        tree.compiler_inputs
            .insert(path_text(&full)?.replace('\\', "/"), source);
    }
    let mut result = finish_capture(root.into(), config.clone(), sensitive, tree, true)?;
    result.id = "native-partial-preview";
    Ok(result)
}
