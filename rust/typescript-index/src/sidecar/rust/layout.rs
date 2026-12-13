//! Resolve conventional targets and unambiguous external mod declarations
//! from captured inputs only. Never invoke Cargo or the repository's build.
use super::{Observations, Result, RustSource, Value, array, json, text};
use crate::CapturedSources;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Default)]
pub(super) struct Membership {
    pub test: bool,
    pub ambiguous: bool,
    pub edition: String,
    pub links: Vec<Value>,
}

pub(super) fn attribute(symbol: &Value, name: &str) -> bool {
    symbol["attributes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|s| {
            let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
            compact
                .strip_prefix("#[")
                .is_some_and(|body| body.starts_with(name))
        })
}

pub(super) fn conditional(symbol: &Value) -> bool {
    symbol["attributes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|s| {
            let attr: String = s.chars().filter(|c| !c.is_whitespace()).collect();
            (attr.starts_with("#[cfg(") && attr != "#[cfg(test)]")
                || attr.starts_with("#[cfg_attr(")
        })
}

fn targets(capture: &CapturedSources, paths: &BTreeSet<&str>) -> Vec<(String, bool, String)> {
    let mut result = Vec::new();
    for (name, content) in &capture.files {
        let path = Path::new(name);
        if path.file_name().and_then(|s| s.to_str()) != Some("Cargo.toml") {
            continue;
        }
        let Some(root) = path
            .parent()
            .and_then(|p| p.strip_prefix(capture.root()).ok())
            .and_then(Path::to_str)
        else {
            continue;
        };
        let prefix = if root.is_empty() {
            String::new()
        } else {
            format!("{}/", root.replace('\\', "/"))
        };
        let Ok(manifest) = content.parse::<toml::Table>() else {
            continue;
        };
        let Some(pkg) = manifest.get("package").and_then(toml::Value::as_table) else {
            continue;
        };
        let Some(edition @ ("2018" | "2021" | "2024")) =
            pkg.get("edition").and_then(toml::Value::as_str)
        else {
            continue;
        };
        if pkg
            .get("name")
            .and_then(toml::Value::as_str)
            .is_none_or(str::is_empty)
        {
            continue;
        }
        let mut target = |rel: &str, test: bool| {
            let path = format!("{prefix}{rel}");
            if paths.contains(path.as_str()) {
                result.push((path, test, edition.to_owned()));
            }
        };
        let enabled = |key: &str| pkg.get(key).is_none_or(|v| v.as_bool() == Some(true));
        if let Some(lib) = manifest
            .get("lib")
            .and_then(|t| t.get("path"))
            .and_then(toml::Value::as_str)
        {
            target(lib, false);
        } else if enabled("autolib") {
            target("src/lib.rs", false);
        }
        if enabled("autobins") {
            target("src/main.rs", false);
        }
        for (kind, dir, flag) in [
            ("bin", "src/bin/", "autobins"),
            ("test", "tests/", "autotests"),
            ("example", "examples/", "autoexamples"),
            ("bench", "benches/", "autobenches"),
        ] {
            if let Some(entries) = manifest.get(kind).and_then(toml::Value::as_array) {
                for item in entries {
                    if let Some(path) = item.get("path").and_then(toml::Value::as_str) {
                        target(path, kind == "test");
                    }
                }
            }
            if enabled(flag) {
                for path in paths {
                    let Some(rel) = path.strip_prefix(&prefix) else {
                        continue;
                    };
                    if rel.strip_prefix(dir).is_some_and(|tail| {
                        !tail.strip_suffix("/main.rs").unwrap_or(tail).contains('/')
                    }) {
                        target(rel, kind == "test");
                    }
                }
            }
        }
    }
    result.sort();
    result.dedup();
    result
}

fn children(
    file: &RustSource,
    observed: &Observations,
    paths: &BTreeSet<&str>,
) -> Result<Vec<(String, Value)>> {
    let path = &file.rel_path;
    let (parent, leaf) = path
        .rsplit_once('/')
        .map_or((String::new(), path.as_str()), |(dir, leaf)| {
            (format!("{dir}/"), leaf)
        });
    let dir = if matches!(leaf, "lib.rs" | "main.rs" | "mod.rs") {
        parent
    } else {
        format!("{parent}{}/", leaf.trim_end_matches(".rs"))
    };
    let mut children = Vec::new();
    let mut units = Vec::new();
    for symbol in &observed.symbols {
        if symbol["rustKind"] != "mod_item"
            || !array(symbol, "scope")?.is_empty()
            || conditional(symbol)
            || attribute(symbol, "cfg(")
            || attribute(symbol, "path=")
        {
            continue;
        }
        let range = &symbol["range"];
        let start = range["startOffset"]
            .as_u64()
            .ok_or("missing Rust module start")? as usize;
        let end = range["endOffset"]
            .as_u64()
            .ok_or("missing Rust module end")? as usize;
        if units.is_empty() {
            units.extend(file.source.encode_utf16());
        }
        let excerpt = String::from_utf16(units.get(start..end).ok_or("invalid Rust module range")?)
            .map_err(|e| e.to_string())?;
        if !excerpt.trim_end().ends_with(';') {
            continue;
        }
        let name = text(symbol, "name")?;
        let candidates = [format!("{dir}{name}.rs"), format!("{dir}{name}/mod.rs")];
        let found = candidates
            .iter()
            .filter(|p| paths.contains(p.as_str()))
            .collect::<Vec<_>>();
        if let [child] = found.as_slice() {
            children.push(((*child).clone(),json!({"filePath":path,"startLine":range["startLine"],"endLine":range["endLine"],"sourceKind":"code","excerpt":excerpt})));
        }
    }
    Ok(children)
}

pub(super) fn resolve(
    capture: &CapturedSources,
    files: &[RustSource],
    observations: &BTreeMap<String, Observations>,
) -> Result<BTreeMap<String, Membership>> {
    let paths = files
        .iter()
        .filter(|f| !observations[&f.rel_path].limits.contains_key("parse-error"))
        .map(|f| f.rel_path.as_str())
        .collect::<BTreeSet<_>>();
    let sources = files
        .iter()
        .map(|f| (f.rel_path.as_str(), f))
        .collect::<BTreeMap<_, _>>();
    let mut owners = BTreeMap::<String, Membership>::new();
    let mut links = Vec::new();
    let mut pending = targets(capture, &paths);
    while let Some((path, test, edition)) = pending.pop() {
        if let Some(prior) = owners.get_mut(&path) {
            prior.ambiguous = true;
            continue;
        }
        owners.insert(
            path.clone(),
            Membership {
                test,
                edition: edition.clone(),
                ..Default::default()
            },
        );
        for (child, evidence) in children(sources[path.as_str()], &observations[&path], &paths)? {
            links.push((path.clone(), child.clone(), evidence));
            pending.push((child, test, edition.clone()));
        }
    }
    // A module reached through several targets cannot establish the crate
    // identity of any descendants. Propagate this before classifying exports.
    let mut pending = owners
        .iter()
        .filter(|(_, info)| info.ambiguous)
        .map(|(path, _)| path.clone())
        .collect::<Vec<_>>();
    while let Some(parent) = pending.pop() {
        for (_, child, _) in links.iter().filter(|(from, _, _)| *from == parent) {
            let item = owners.get_mut(child).ok_or("missing Rust child")?;
            if !item.ambiguous {
                item.ambiguous = true;
                pending.push(child.clone());
            }
        }
    }
    for (from, to, mut evidence) in links {
        if owners[&from].ambiguous || owners[&to].ambiguous {
            continue;
        }
        let id = |p: &str| format!("{}:{p}", if owners[p].test { "test" } else { "mod" });
        if owners[&from].test {
            evidence["sourceKind"] = json!("test");
        }
        let specifier = evidence
            .as_object_mut()
            .and_then(|e| e.remove("excerpt"))
            .ok_or("missing Rust module specifier")?;
        let edge = json!({"factType":"edge","kind":"imports","from":id(&from),"to":id(&to),
            "metadata":{"specifier":specifier},"evidence":[evidence]});
        owners
            .get_mut(&from)
            .ok_or("missing Rust parent")?
            .links
            .push(edge);
    }
    Ok(owners)
}
