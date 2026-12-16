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
    pub hidden: bool,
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

type Manifests = BTreeMap<String, toml::Table>;

fn manifests(capture: &CapturedSources) -> Manifests {
    let mut result = Manifests::new();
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
        if let Ok(manifest) = content.parse::<toml::Table>() {
            result.insert(root.replace('\\', "/"), manifest);
        }
    }
    result
}

// The bounded package-version grammar used by the original structural reader.
// This is not a full Cargo manifest or SemVer validator.
fn package_version(value: &str) -> bool {
    let suffix = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    };
    let (version, build) = value
        .split_once('+')
        .map_or((value, None), |(v, b)| (v, Some(b)));
    let (core, pre) = version
        .split_once('-')
        .map_or((version, None), |(v, p)| (v, Some(p)));
    let mut parts = core.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
    }) && parts.next().is_none()
        && pre.is_none_or(suffix)
        && build.is_none_or(suffix)
}

fn package_field<'a>(
    all: &'a Manifests,
    root: &str,
    package: &'a toml::Table,
    field: &str,
) -> Option<&'a str> {
    let value = package.get(field)?;
    if let Some(s) = value.as_str() {
        return Some(s);
    }
    let inherited = value.as_table()?;
    if inherited.len() != 1 || inherited.get("workspace")?.as_bool() != Some(true) {
        return None;
    }
    // Only literal, uniquely evidenced members can inherit. No directory
    // scans, glob expansion, or fallback to an unrelated outer workspace.
    let mut owner = None;
    let mut ancestor = root;
    loop {
        if let Some(ws) = all.get(ancestor).and_then(|m| m.get("workspace"))
            && let Some(fields) = ws.get("package").and_then(toml::Value::as_table)
        {
            let member = root[ancestor.len()..].trim_start_matches('/');
            let declared = member.is_empty()
                || ws
                    .get("members")
                    .and_then(toml::Value::as_array)
                    .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(member)));
            if declared && owner.replace(fields).is_some() {
                return None;
            }
        }
        if ancestor.is_empty() {
            break;
        }
        ancestor = ancestor.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
    owner?.get(field)?.as_str()
}

fn target_path(root: &str, raw: &str, directories: &BTreeSet<&str>) -> Option<String> {
    if raw.starts_with('/')
        || raw.contains(['\\', ':', '\0', '\r', '\n'])
        || matches!(raw.rsplit('/').next()?, "" | "." | "..")
    {
        return None;
    }
    let mut path = root.to_owned();
    for component in raw.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                // A cancelled component could be a symlink. Only ascend from
                // directories already evidenced by the confined capture.
                if path.is_empty() || !directories.contains(path.as_str()) {
                    return None;
                }
                path.truncate(path.rfind('/').unwrap_or(0));
            }
            name => {
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(name);
            }
        }
    }
    Some(path)
}

#[derive(Default)]
struct Targets {
    roots: Vec<(String, bool, String)>,
    foreign: BTreeSet<String>,
}

fn targets(all: &Manifests, paths: &BTreeSet<&str>) -> Targets {
    let mut result = Targets::default();
    let mut directories = BTreeSet::new();
    for mut path in all.keys().map(String::as_str).chain(paths.iter().copied()) {
        while let Some((parent, _)) = path.rsplit_once('/') {
            if !directories.insert(parent) {
                break;
            }
            path = parent;
        }
    }
    directories.extend(all.keys().map(String::as_str));
    for (root, manifest) in all {
        let prefix = if root.is_empty() {
            String::new()
        } else {
            format!("{root}/")
        };
        let Some(pkg) = manifest.get("package").and_then(toml::Value::as_table) else {
            continue;
        };
        let Some(edition @ ("2018" | "2021" | "2024")) = package_field(all, root, pkg, "edition")
        else {
            continue;
        };
        let Some(name) = pkg.get("name").and_then(toml::Value::as_str) else {
            continue;
        };
        if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || !package_field(all, root, pkg, "version").is_some_and(package_version)
            || [
                "autolib",
                "autobins",
                "autotests",
                "autoexamples",
                "autobenches",
            ]
            .iter()
            .any(|key| pkg.get(*key).is_some_and(|v| v.as_bool().is_none()))
        {
            continue;
        }
        let mut local_path = |raw: &str| {
            let path = target_path(root, raw, &directories)?;
            if !paths.contains(path.as_str()) {
                return None;
            }
            if let Some(rel) = path.strip_prefix(&prefix) {
                Some(rel.to_owned())
            } else {
                // A path outside the declaring package cannot grant ownership.
                // Keep it as a conflict if another package owns that source.
                result.foreign.insert(path);
                None
            }
        };
        let mut target = |rel: &str, test: bool| {
            let path = format!("{prefix}{rel}");
            if paths.contains(path.as_str()) {
                result.roots.push((path, test, edition.to_owned()));
            }
        };
        let enabled = |key: &str| pkg.get(key).is_none_or(|v| v.as_bool() == Some(true));
        if let Some(lib) = manifest.get("lib").and_then(|t| t.get("path")) {
            if let Some(path) = lib.as_str().and_then(&mut local_path) {
                target(&path, false);
            }
        } else if enabled("autolib") {
            target("src/lib.rs", false);
        }
        for (kind, dir, flag) in [
            ("bin", "src/bin/", "autobins"),
            ("test", "tests/", "autotests"),
            ("example", "examples/", "autoexamples"),
            ("bench", "benches/", "autobenches"),
        ] {
            // An explicit target can rename the conventional one at this
            // path. Only suppress that automatic claim in this manifest and
            // target kind. Distinct named targets must still reach resolve.
            let mut explicit = BTreeMap::<String, BTreeSet<Option<&str>>>::new();
            for item in manifest
                .get(kind)
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(path) = item
                    .get("path")
                    .and_then(toml::Value::as_str)
                    .and_then(&mut local_path)
                    && explicit
                        .entry(path.clone())
                        .or_default()
                        .insert(item.get("name").and_then(toml::Value::as_str))
                {
                    target(&path, kind == "test");
                }
            }
            if !enabled(flag) {
                continue;
            }
            if kind == "bin" && !explicit.contains_key("src/main.rs") {
                target("src/main.rs", false);
            }
            for rel in paths.iter().filter_map(|path| path.strip_prefix(&prefix)) {
                if rel.strip_prefix(dir).is_some_and(|tail| {
                    !tail.strip_suffix("/main.rs").unwrap_or(tail).contains('/')
                }) && !explicit.contains_key(rel)
                {
                    target(rel, kind == "test");
                }
            }
        }
    }
    // Equal tuples from different targets are evidence of ambiguous ownership.
    result.roots.sort();
    result
}

// The existing structural profile reports the written visibility of a symbol.
// Before extending it through an inline namespace, keep the full visibility
// chain. A private segment cannot confer a new public export on a child.
#[derive(Clone, Copy, Default)]
struct Route {
    private: bool,
    inline: bool,
}

struct Child {
    path: String,
    evidence: Value,
    route: Route,
}

struct Module<'a> {
    symbol: &'a Value,
    start: usize,
    end: usize,
    eligible: bool,
}

fn identifier(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

fn modules(observed: &Observations) -> Result<BTreeMap<Vec<&str>, Module<'_>>> {
    let mut modules = BTreeMap::new();
    for symbol in &observed.symbols {
        if symbol["rustKind"] != "mod_item" {
            continue;
        }
        let mut scope = array(symbol, "scope")?
            .iter()
            .map(|s| s.as_str().map(identifier).ok_or("invalid Rust scope"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        scope.push(identifier(text(symbol, "name")?));
        let range = &symbol["range"];
        let item = Module {
            symbol,
            start: range["startOffset"]
                .as_u64()
                .ok_or("missing Rust module start")? as usize,
            end: range["endOffset"]
                .as_u64()
                .ok_or("missing Rust module end")? as usize,
            eligible: !conditional(symbol)
                && symbol["inheritedConditional"] != true
                && symbol["inheritedTest"] != true
                && !attribute(symbol, "cfg(")
                && !attribute(symbol, "path="),
        };
        // A repeated declaration cannot identify one unambiguous module.
        modules
            .entry(scope)
            .and_modify(|prior: &mut Module<'_>| prior.eligible = false)
            .or_insert(item);
    }
    Ok(modules)
}

fn children(
    file: &RustSource,
    observed: &Observations,
    sources: &BTreeMap<&str, &RustSource>,
    parent_route: Option<Route>,
) -> Result<Vec<Child>> {
    let path = &file.rel_path;
    let (parent, leaf) = path
        .rsplit_once('/')
        .map_or((String::new(), path.as_str()), |(dir, leaf)| {
            (format!("{dir}/"), leaf)
        });
    let dir = if parent_route.is_none() || leaf == "mod.rs" {
        parent
    } else {
        format!("{parent}{}/", leaf.trim_end_matches(".rs"))
    };
    let modules = modules(observed)?;
    let mut children = Vec::new();
    let mut units = Vec::new();
    'module: for (parts, module) in &modules {
        if !module.eligible {
            continue;
        }
        if units.is_empty() {
            units.extend(file.source.encode_utf16());
        }
        let span = units
            .get(module.start..module.end)
            .ok_or("invalid Rust module range")?;
        if span.last() != Some(&u16::from(b';')) {
            continue;
        }
        // Scope also contains functions, traits and impls. Require a unique,
        // enclosing mod_item for every prefix, not just matching names.
        let mut route = parent_route.unwrap_or_default();
        route.inline |= parts.len() > 1;
        route.private |= module.symbol["visibility"] != "pub";
        let mut inner = module;
        for depth in (1..parts.len()).rev() {
            let Some(outer) = modules.get(&parts[..depth]) else {
                continue 'module;
            };
            if !outer.eligible || outer.start >= inner.start || outer.end <= inner.end {
                continue 'module;
            }
            route.private |= outer.symbol["visibility"] != "pub";
            inner = outer;
        }
        let base = format!("{dir}{}", parts.join("/"));
        let mut found = [format!("{base}.rs"), format!("{base}/mod.rs")]
            .into_iter()
            .filter(|candidate| sources.contains_key(candidate.as_str()));
        if let (Some(child), None) = (found.next(), found.next()) {
            let range = &module.symbol["range"];
            let excerpt = String::from_utf16(span).map_err(|e| e.to_string())?;
            children.push(Child {
                path: child,
                evidence: json!({"filePath":path,"startLine":range["startLine"],
                    "endLine":range["endLine"],"sourceKind":"code","excerpt":excerpt}),
                route,
            });
        }
    }
    Ok(children)
}

pub(super) fn resolve(
    capture: &CapturedSources,
    files: &[RustSource],
    observations: &BTreeMap<String, Observations>,
    selected_tests: &BTreeSet<&str>,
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
    let Targets { roots, foreign } = targets(&manifests(capture), &paths);
    let mut pending = roots
        .into_iter()
        .map(|(path, test, edition)| (path, test, edition, None::<Route>))
        .collect::<Vec<_>>();
    while let Some((path, test, edition, route)) = pending.pop() {
        if let Some(prior) = owners.get_mut(&path) {
            prior.ambiguous = true;
            continue;
        }
        owners.insert(
            path.clone(),
            Membership {
                // A discovery role applies to this file only. Cargo test
                // targets propagate to all their children.
                test: test || selected_tests.contains(path.as_str()),
                edition: edition.clone(),
                hidden: route.is_some_and(|r| r.inline && r.private),
                ambiguous: foreign.contains(&path),
                links: Vec::new(),
            },
        );
        for child in children(
            sources[path.as_str()],
            &observations[&path],
            &sources,
            route,
        )? {
            // Resolve ambiguity against all selected sources before dropping
            // malformed files. A parse error cannot select its sibling.
            if !paths.contains(child.path.as_str()) {
                continue;
            }
            links.push((path.clone(), child.path.clone(), child.evidence));
            pending.push((child.path, test, edition.clone(), Some(child.route)));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_identity_needs_a_bounded_version_and_unique_inheritance() {
        let paths = BTreeSet::from(["src/lib.rs", "crate/src/lib.rs"]);
        for version in [
            "",
            "version=1",
            "version='invalid semver'",
            "version='1.2'",
            "version='1.2.3+'",
        ] {
            let manifest = format!("[package]\nname='app'\nedition='2021'\n{version}");
            let all = Manifests::from([(String::new(), manifest.parse().unwrap())]);
            assert!(targets(&all, &paths).roots.is_empty(), "{version}");
        }
        let member = "[package]\nname='member'\nedition.workspace=true\nversion.workspace=true";
        let mut all = Manifests::from([("crate".into(), member.parse().unwrap())]);
        let workspace = "[workspace]\nmembers=['crate']\n[workspace.package]\nedition='2024'\nversion='1.2.3-rc.1+build'";
        assert!(targets(&all, &paths).roots.is_empty());
        all.insert(String::new(), workspace.parse().unwrap());
        assert_eq!(
            targets(&all, &paths).roots,
            vec![("crate/src/lib.rs".to_owned(), false, "2024".to_owned())]
        );
        all.insert(
            "crate".into(),
            format!("{member}\n{workspace}").parse().unwrap(),
        );
        assert!(targets(&all, &paths).roots.is_empty());
    }

    #[test]
    fn explicit_paths_use_only_captured_directories_and_files() {
        let package = "[package]\nname='app'\nedition='2021'\nversion='1.0.151'\nautobins=false\nautolib=false";
        let paths = BTreeSet::from(["app/src/lib.rs", "app/src/main.rs", "other/src/main.rs"]);
        let source = format!(
            "{package}\n[lib]\npath='./src/lib.rs'\n[[bin]]\npath='src/../src/main.rs'\n[[bin]]\npath='../other/src/main.rs'"
        );
        let all = Manifests::from([("app".into(), source.parse().unwrap())]);
        let found = targets(&all, &paths);
        assert_eq!(
            found.roots.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(),
            ["app/src/lib.rs", "app/src/main.rs"]
        );
        assert_eq!(
            found.foreign,
            BTreeSet::from(["other/src/main.rs".to_owned()])
        );
        for path in [
            "/src/main.rs",
            "C:/src/main.rs",
            r"src\main.rs",
            "../../app/src/main.rs",
            "unseen/../src/main.rs",
        ] {
            let source = format!("{package}\n[[bin]]\npath='{path}'");
            let all = Manifests::from([("app".into(), source.parse().unwrap())]);
            let found = targets(&all, &paths);
            assert!(found.roots.is_empty() && found.foreign.is_empty(), "{path}");
        }
    }

    #[test]
    fn distinct_cargo_targets_and_manifests_are_not_automatic_duplicates() -> Result<()> {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::acquire::normal_root(temp.path().canonicalize().unwrap())?;
        let mut candidates = Vec::new();
        let mut sources = Vec::new();
        let mut files = Vec::new();
        for (dir, targets) in [
            ("", "[[bin]]\nname='outer'\npath='sub/src/main.rs'"),
            ("sub/", ""),
            (
                "sibling/",
                "[[bin]]\nname='outside'\npath='../other/src/main.rs'",
            ),
            ("other/", ""),
            ("dot/", "[[bin]]\nname='another'\npath='./src/main.rs'"),
            (
                "shared/",
                "[lib]\npath='src/shared.rs'\n[[bin]]\nname='shared'\npath='src/shared.rs'",
            ),
            (
                "two/",
                "[[bin]]\nname='first'\npath='src/main.rs'\n[[bin]]\nname='second'\npath='src/main.rs'",
            ),
            (
                "renamed/",
                "[[bin]]\nname='other'\npath='src/main.rs'\n[[test]]\nname='also_renamed'\npath='tests/check.rs'",
            ),
        ] {
            let path = format!("{dir}Cargo.toml");
            let package = if dir.is_empty() {
                "root"
            } else {
                dir.trim_end_matches('/')
            };
            let manifest = format!(
                "[package]\nname='{package}'\nversion='0.1.0'\nedition='2021'\n{targets}\n"
            );
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(&path), manifest).unwrap();
            candidates.push(
                json!({"relPath":path,"language":"unknown","selectionDecision":"excluded",
                "analysisOutcome":"not_applicable","reason":"INCLUDE_MISS"}),
            );
        }
        for (path, source) in [
            ("sub/src/main.rs", "pub mod child;"),
            ("other/src/main.rs", "pub mod child;"),
            ("other/src/child.rs", "pub fn example() {}"),
            ("dot/src/main.rs", "fn main() {}"),
            ("sub/src/child.rs", "pub fn value() {}"),
            ("shared/src/shared.rs", "fn main() {}"),
            ("two/src/main.rs", "fn main() {}"),
            ("renamed/src/main.rs", "fn main() {}"),
            ("renamed/tests/check.rs", "#[test] fn check() {}"),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), source).unwrap();
            candidates.push(json!({"relPath":path,"language":"rust","selectionDecision":"selected","reason":"SELECTED"}));
            sources.push(json!({"relPath":path,"language":"rust","role":if path.contains("/tests/") {"test"} else {"source"},"content":source}));
            files.push(RustSource {
                rel_path: path.into(),
                source: source.into(),
            });
        }
        let config = json!({"repositoryRoot":root,"version":2,"selectionMode":"globs-v1","languages":{"rust":"on"}});
        let discovery = json!({"candidates":candidates,"files":sources,"dependencies":[]});
        let capture = crate::acquire::retain_mixed(&root, &config, &discovery, true, false)?;
        let observed = super::super::extract(&files, true)?;
        let owners = resolve(&capture, &files, &observed, &BTreeSet::new())?;
        for path in [
            "sub/src/main.rs",
            "sub/src/child.rs",
            "other/src/main.rs",
            "other/src/child.rs",
            "shared/src/shared.rs",
            "two/src/main.rs",
        ] {
            assert!(owners[path].ambiguous, "{path}");
            assert!(owners[path].links.is_empty(), "{path}");
        }
        assert!(!owners["dot/src/main.rs"].ambiguous);
        assert!(!owners["renamed/src/main.rs"].ambiguous);
        assert!(!owners["renamed/tests/check.rs"].ambiguous);
        assert!(owners["renamed/tests/check.rs"].test);
        Ok(())
    }

    #[test]
    fn inline_children_require_an_unambiguous_chain_of_unconditional_modules() {
        let file = RustSource {
            rel_path: "src/parent.rs".into(),
            source: r#"
                // UTF-16 offsets after 🦀
                pub mod outer { pub mod r#type { pub mod child; } }
                mod hidden { pub mod child; }
                pub mod restricted { pub(crate) mod child; }
                #[cfg(test)] mod tests { pub mod child; }
                #[cfg(feature = "x")] mod flag { pub mod child; }
                #[cfg_attr(test, path = "other")] mod choice { pub mod child; }
                #[path = "other"] mod redirect { pub mod child; }
                mod redirected { #[path = "other.rs"] pub mod child; }
                mod both { pub mod child; }
                mod duplicate { pub mod child; }
                mod duplicate {}
                fn local() { mod child; }
            "#
            .into(),
        };
        let observed =
            super::super::extract(std::slice::from_ref(&file), true).expect("extract modules");
        let facts = &observed[&file.rel_path];
        assert!(!facts.limits.contains_key("parse-error"));
        let sources = [
            "src/parent/outer/type/child/mod.rs",
            "src/parent/hidden/child.rs",
            "src/parent/restricted/child.rs",
            "src/parent/tests/child.rs",
            "src/parent/flag/child.rs",
            "src/parent/choice/child.rs",
            "src/parent/redirect/child.rs",
            "src/parent/redirected/child.rs",
            "src/parent/both/child.rs",
            "src/parent/both/child/mod.rs",
            "src/parent/duplicate/child.rs",
            "src/parent/local/child.rs",
            "src/parent/child.rs",
        ]
        .into_iter()
        .map(|name| (name, &file))
        .collect();
        let children =
            children(&file, facts, &sources, Some(Route::default())).expect("resolve modules");
        let paths = children
            .iter()
            .map(|c| (c.path.as_str(), c.route.private))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            paths,
            BTreeMap::from([
                ("src/parent/hidden/child.rs", true),
                ("src/parent/outer/type/child/mod.rs", false),
                ("src/parent/restricted/child.rs", true)
            ])
        );
        assert!(children.iter().all(|c| c.route.inline));
        assert_eq!(
            children
                .iter()
                .find(|c| !c.route.private)
                .expect("public child")
                .evidence["excerpt"],
            "pub mod child;"
        );
    }
}
