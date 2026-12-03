use super::{Failure, compare};
use crate::{PythonGraphFile, PythonGraphRole};
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix::{Directory, open_root};
#[cfg(windows)]
use windows::{Directory, open_root};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Directory,
    Regular,
    Link,
    Other,
}

const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_CAPTURE_BYTES: u64 = 16 * MAX_FILE_BYTES;
const MAX_ENTRIES: usize = 4096;
const MAX_DEPTH: usize = 32;

#[derive(Default)]
pub(super) struct Sources {
    pub(super) files: Vec<PythonGraphFile<'static>>,
    pub(super) excluded_paths: Vec<(String, &'static str)>,
    pub(super) typescript_sources: Vec<Value>,
    pub(super) root_package: Option<String>,
    pub(super) root_tsconfig: Option<String>,
    pub(super) root_workspace: bool,
    #[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
    pub(super) root_pyproject: Option<String>,
    entries: usize,
    captured_bytes: u64,
}

fn regular_text(directory: &Directory, name: &str, budget: &mut u64) -> Result<String, Failure> {
    let descriptor = directory.read_file(name)?;
    let limit = MAX_FILE_BYTES.min(*budget);
    let mut buffer = Vec::new();
    descriptor.take(limit + 1).read_to_end(&mut buffer)?;
    if buffer.len() as u64 > limit {
        return Err("Python capture byte limit exceeded".into());
    }
    *budget -= buffer.len() as u64;
    Ok(String::from_utf8(buffer)?)
}

fn file_role(path: &str, name: &str) -> PythonGraphRole {
    let basename = name.strip_suffix(".py").unwrap_or(name);
    let is_test = path
        .split('/')
        .any(|part| matches!(part, "test" | "tests" | "__tests__"))
        || basename
            .strip_prefix("test_")
            .is_some_and(|tail| !tail.is_empty())
        || basename
            .strip_suffix("_test")
            .is_some_and(|head| !head.is_empty());
    if is_test {
        PythonGraphRole::Test
    } else {
        PythonGraphRole::Source
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Selection {
    PythonOnly,
    SetupPolyglot,
    #[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
    WorkspaceLedgerProbe,
}

const POLYGLOT_INCLUDES: &[&str] = &[
    "src/**/*.{ts,tsx,mts,cts,py}",
    "packages/*/src/**/*.{ts,tsx,mts,cts,py}",
    "apps/*/src/**/*.{ts,tsx,mts,cts,py}",
    "test/**/*.{ts,tsx,mts,cts,py}",
    "tests/**/*.{ts,tsx,mts,cts,py}",
    "docs/**/*.{md,mdx}",
    "migrations/**/*.{sql,ts,py}",
];

impl Selection {
    pub(super) fn workspace_ledger_probe(self) -> bool {
        #[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
        if self == Self::WorkspaceLedgerProbe {
            return true;
        }
        false
    }

    fn accepts_config(self, config: &Value) -> bool {
        config["selectionMode"] == "globs-v1"
            && config["languages"]["python"] == "on"
            && config["languages"]["rust"] != "on"
            && config.get("rust").is_none()
            && match self {
                Self::PythonOnly => {
                    config["include"] == json!(["**/*.py"]) && config["exclude"] == json!([])
                }
                #[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
                Self::WorkspaceLedgerProbe => {
                    config["include"] == json!(["**/*.py"]) && config["exclude"] == json!([])
                }
                Self::SetupPolyglot => {
                    config["include"] == json!(POLYGLOT_INCLUDES)
                        && config["exclude"]
                            == json!(["node_modules", "dist", ".semctx", ".git", "coverage"])
                        && config["migrationsDirs"] == json!(["migrations"])
                        && config["languages"]
                            == json!({"typescript": "on", "python": "on", "markdown": "on", "sql": "on"})
                }
            }
    }

    fn selects_python(self, path: &str) -> bool {
        match self {
            Self::PythonOnly => true,
            #[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
            Self::WorkspaceLedgerProbe => true,
            Self::SetupPolyglot => path.split_once('/').is_some_and(|(directory, _)| {
                matches!(directory, "src" | "test" | "tests" | "migrations")
            }),
        }
    }
}

fn capture_files(
    sources: &mut Sources,
    directory: &Directory,
    prefix: &str,
    depth: usize,
    selection: Selection,
    expected_links: &mut Option<std::collections::BTreeSet<&str>>,
) -> Result<(), Failure> {
    if depth > MAX_DEPTH {
        return Err("Python capture directory depth limit exceeded".into());
    }
    for entry in directory.entries()? {
        let name = entry?;
        let name = name.as_str();
        if matches!(
            name,
            "." | ".."
                | "node_modules"
                | ".git"
                | ".semctx"
                | "dist"
                | "build"
                | "coverage"
                | ".turbo"
                | ".next"
        ) {
            continue;
        }
        sources.entries += 1;
        if sources.entries > MAX_ENTRIES {
            return Err("Python capture directory entry limit exceeded".into());
        }
        if name.contains(['\\', ':']) || name.chars().any(char::is_control) {
            return Err("outside bounded ordinary Python capture path".into());
        }
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        if expected_links.is_some()
            && [
                "pyproject.toml",
                "package.json",
                "tsconfig.json",
                "Cargo.toml",
            ]
            .iter()
            .any(|canonical| name != *canonical && name.eq_ignore_ascii_case(canonical))
        {
            return Err("unsupported case alias of a Python workspace manifest".into());
        }
        let workspace_probe = selection.workspace_ledger_probe();
        if (name == "pyproject.toml" && (!workspace_probe || !prefix.is_empty()))
            || workspace_probe && matches!(name, "package.json" | "tsconfig.json" | "Cargo.toml")
            || name == "package.json" && (selection == Selection::PythonOnly || !prefix.is_empty())
            || name == "tsconfig.json"
                && selection == Selection::SetupPolyglot
                && !prefix.is_empty()
        {
            return Err("unsupported workspace manifest or configuration".into());
        }
        match directory.entry(name)? {
            Entry::Directory => {
                if matches!(prefix, "apps" | "packages") {
                    return Err("workspace layout is outside bounded Python capture".into());
                }
                let child = directory.child(name)?;
                match child.entry(".git") {
                    Ok(_) if workspace_probe => return Err("unsupported nested Git scope".into()),
                    Ok(Entry::Regular | Entry::Link) => continue,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
                capture_files(sources, &child, &path, depth + 1, selection, expected_links)?;
            }
            #[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
            Entry::Regular if workspace_probe && name == "pyproject.toml" => {
                let mut budget = MAX_CAPTURE_BYTES - sources.captured_bytes;
                sources.root_pyproject = Some(regular_text(directory, name, &mut budget)?);
                sources.captured_bytes = MAX_CAPTURE_BYTES - budget;
                sources.excluded_paths.push((path, "unknown"));
            }
            Entry::Regular
                if workspace_probe && (name.ends_with(".md") || name.ends_with(".mdx")) =>
            {
                sources.excluded_paths.push((path, "markdown"));
            }
            Entry::Regular if name.ends_with(".py") && selection.selects_python(&path) => {
                let mut budget = MAX_CAPTURE_BYTES - sources.captured_bytes;
                let content = regular_text(directory, name, &mut budget)?;
                sources.captured_bytes = MAX_CAPTURE_BYTES - budget;
                let role = file_role(&path, name);
                sources.files.push(PythonGraphFile {
                    rel_path: Cow::Owned(path),
                    content: Cow::Owned(content),
                    role,
                });
            }
            Entry::Regular if name.ends_with(".py") => {
                sources.excluded_paths.push((path, "python"))
            }
            Entry::Regular
                if matches!(name, "package.json" | "tsconfig.json")
                    && selection == Selection::SetupPolyglot =>
            {
                let mut budget = MAX_CAPTURE_BYTES - sources.captured_bytes;
                let content = regular_text(directory, name, &mut budget)?;
                sources.captured_bytes = MAX_CAPTURE_BYTES - budget;
                if name == "tsconfig.json" {
                    sources.root_tsconfig = Some(content);
                } else {
                    sources.root_package = Some(content);
                }
                sources.excluded_paths.push((path, "unknown"));
            }
            Entry::Regular
                if selection == Selection::SetupPolyglot
                    && prefix == "src"
                    && name.ends_with(".ts")
                    && !name.ends_with(".d.ts")
                    && !name.ends_with(".test.ts")
                    && !name.ends_with(".spec.ts") =>
            {
                let mut budget = MAX_CAPTURE_BYTES - sources.captured_bytes;
                let content = regular_text(directory, name, &mut budget)?;
                sources.captured_bytes = MAX_CAPTURE_BYTES - budget;
                let test = content.contains("vitest")
                    || content.contains("bun:test")
                    || content.contains("node:test");
                if test {
                    return Err(
                        "test-like TypeScript companion outside bounded Python capture".into(),
                    );
                }
                sources
                    .typescript_sources
                    .push(json!({"relPath": path, "role": "source",
                    "language": "typescript", "content": content.replace("\r\n", "\n")}));
            }
            Entry::Regular
                if ![
                    ".rs", ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".md",
                    ".mdx", ".sql",
                ]
                .iter()
                .any(|suffix| name.ends_with(suffix)) =>
            {
                sources.excluded_paths.push((path, "unknown"));
            }
            Entry::Link
                if workspace_probe
                    && prefix == "docs"
                    && name.ends_with(".md")
                    && expected_links
                        .as_mut()
                        .is_some_and(|links| links.remove(path.as_str())) => {}
            _ => return Err("unsupported discovery input in Python capture".into()),
        }
    }
    Ok(())
}

#[cfg(feature = "pinned-lezer")]
pub(super) fn raw_index_config(root: &Path) -> Result<String, Failure> {
    let (_, descriptor) = open_root(root)?;
    let mut budget = MAX_FILE_BYTES;
    regular_text(&descriptor.child(".semctx")?, "config.json", &mut budget)
}

pub(super) fn acquire(
    root: &Path,
    selection: Selection,
) -> Result<(PathBuf, Value, Sources, String), Failure> {
    acquire_with_links(root, selection, &[])
}

pub(super) fn acquire_with_links(
    root: &Path,
    selection: Selection,
    links: &[&str],
) -> Result<(PathBuf, Value, Sources, String), Failure> {
    let (canonical_root, descriptor) = open_root(root)?;
    let root_name = canonical_root
        .file_name()
        .and_then(|part| part.to_str())
        .ok_or("unrepresentable repository name")?;
    if root_name.len() > 60
        || root_name.split('-').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
    {
        return Err("repository name requires unsupported slug normalization".into());
    }
    let root_path = canonical_root
        .to_str()
        .ok_or("repository root is not UTF-8")?;
    descriptor.child(".git")?;
    let workspace = descriptor.child(".semctx")?;
    for (name, expected) in [
        ("context-packs", Entry::Directory),
        ("semctx.db", Entry::Regular),
        ("verification-state.json", Entry::Regular),
    ] {
        match workspace.entry(name) {
            Ok(kind) if kind == expected => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => return Err("unsupported Semctx workspace entry".into()),
            Err(error) => return Err(error.into()),
        }
    }
    let mut config_budget = MAX_FILE_BYTES;
    let config_bytes = regular_text(&workspace, "config.json", &mut config_budget)?;
    let ConfigProjection::Parsed(config) = project_config(&config_bytes) else {
        return Err("unsupported Python repository configuration".into());
    };
    if config.version() != ConfigVersion::V2 {
        return Err("expected ordinary v2 Python configuration".into());
    }
    let mut config = config.into_json();
    if !selection.accepts_config(&config) {
        return Err("outside bounded ordinary v2 Python selection".into());
    }
    config["repositoryRoot"] = json!(root_path);
    let mut sources = Sources::default();
    let mut expected_links = (!links.is_empty()).then(|| links.iter().copied().collect());
    capture_files(
        &mut sources,
        &descriptor,
        "",
        0,
        selection,
        &mut expected_links,
    )?;
    if expected_links.is_some_and(|links| !links.is_empty()) {
        return Err("missing verified docs links from Python capture".into());
    }
    sources
        .files
        .sort_by(|left, right| compare(&left.rel_path, &right.rel_path));
    Ok((canonical_root, config, sources, config_bytes))
}
