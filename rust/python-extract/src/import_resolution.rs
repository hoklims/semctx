use crate::{Import, PythonExtraction, SourceRange};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PythonImportResolution<'a> {
    pub resolved: Vec<ResolvedPythonImport<'a>>,
    pub reasons_by_path: BTreeMap<&'a str, Vec<String>>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPythonImport<'a> {
    pub from_rel_path: &'a str,
    pub to_rel_path: &'a str,
    pub range: &'a SourceRange,
    pub specifier: String,
}

pub fn resolve_python_imports(extraction: &PythonExtraction) -> PythonImportResolution<'_> {
    let mut paths_by_module: HashMap<String, Vec<&str>> = HashMap::new();
    for module in &extraction.modules {
        paths_by_module
            .entry(module_name(&module.rel_path))
            .or_default()
            .push(&module.rel_path);
    }
    let mut resolved = Vec::new();
    let mut reasons_by_path: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for import in &extraction.imports {
        let from_rel_path = import.from_rel_path.as_str();
        if import.names.iter().any(|name| name.name == "*") {
            reasons_by_path
                .entry(from_rel_path)
                .or_default()
                .push(format!(
                    "star-import:{}:Star imports do not expose deterministic imported names",
                    import.range.start_line
                ));
        }
        let specifier = format!(
            "{}{}:{}",
            ".".repeat(import.relative_level),
            import.module.as_deref().unwrap_or_default(),
            import
                .names
                .iter()
                .map(|name| name.name.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
        let matches: BTreeSet<&str> = target_modules(import)
            .iter()
            .filter_map(|name| paths_by_module.get(name))
            .flatten()
            .copied()
            .collect();
        match matches.len() {
            1 => {
                if let Some(&to_rel_path) = matches.first().filter(|&&path| path != from_rel_path) {
                    resolved.push(ResolvedPythonImport {
                        from_rel_path,
                        to_rel_path,
                        range: &import.range,
                        specifier,
                    });
                }
            }
            _ => reasons_by_path
                .entry(from_rel_path)
                .or_default()
                .push(format!(
                    "unresolved-import:{}:{specifier}",
                    import.range.start_line
                )),
        }
    }
    for reasons in reasons_by_path.values_mut() {
        reasons.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
        reasons.dedup();
    }
    PythonImportResolution {
        resolved,
        reasons_by_path,
    }
}

fn module_name(path: &str) -> String {
    let path = path.strip_suffix(".py").unwrap_or(path);
    path.strip_suffix("/__init__")
        .unwrap_or(path)
        .replace('/', ".")
}

fn target_modules(import: &Import) -> Vec<String> {
    if import.relative_level == 0 {
        return import.module.iter().cloned().collect();
    }
    let importer = module_name(&import.from_rel_path);
    let package = if import.from_rel_path.ends_with("/__init__.py") {
        &importer
    } else {
        importer.rsplit_once('.').map_or("", |(package, _)| package)
    };
    let mut parts: Vec<&str> = package.split('.').filter(|part| !part.is_empty()).collect();
    parts.truncate(parts.len().saturating_sub(import.relative_level - 1));
    let name_in_package = |name| {
        parts
            .iter()
            .copied()
            .chain([name])
            .collect::<Vec<_>>()
            .join(".")
    };
    match import.module.as_deref() {
        Some(module) => vec![name_in_package(module)],
        None => import
            .names
            .iter()
            .filter(|name| name.name != "*")
            .map(|name| name_in_package(name.name.as_str()))
            .collect(),
    }
}
