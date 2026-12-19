use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{File, symlink_metadata};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;

mod retained;
pub(crate) use retained::{retain_discovery, verify_physical_inventory};
mod partial;
pub(crate) use partial::retain_mixed;

const MAX_FILE_BYTES: u64 = 1024 * 1024;
// Ordinary repository capture limits (decoupled from the 8 MiB repeated Rust marker excerpt budget).
pub(crate) const MAX_CAPTURE_BYTES: usize = 32 * MAX_FILE_BYTES as usize;
const MAX_ENTRIES: usize = 16_384;
const MAX_DEPTH: usize = 32;
const EXCLUDED: &[&str] = &[
    ".git",
    ".semctx",
    "node_modules",
    "dist",
    "build",
    "coverage",
    ".turbo",
    ".next",
];

#[derive(Eq, PartialEq, Serialize)]
pub struct CapturedSources {
    id: &'static str,
    cwd: String,
    sdk_directory: &'static str,
    pub(crate) case_sensitive: bool,
    pub(crate) roots: Vec<String>,
    pub(crate) files: BTreeMap<String, String>,
    pub(crate) options: Value,
    pub(crate) roles: BTreeMap<String, &'static str>,
    retained: bool,
    qualified: bool,
    #[serde(skip)]
    pub(crate) config: Value,
    #[serde(skip)]
    pub(crate) excluded: BTreeMap<String, &'static str>,
    #[serde(skip)]
    pub(crate) package: Option<String>,
}

impl CapturedSources {
    pub(crate) fn partial(&self) -> bool {
        self.id == "native-partial-preview"
    }

    pub(crate) fn mixed(&self) -> bool {
        self.id == "native-mixed-preview"
    }

    pub(crate) fn multi_language(&self) -> bool {
        self.partial() || self.mixed()
    }

    pub fn root(&self) -> &Path {
        Path::new(&self.cwd)
    }

    pub fn configuration(&self) -> &Value {
        &self.config
    }

    pub fn compiler_input_paths(&self) -> impl Iterator<Item = &Path> {
        self.files.keys().map(Path::new)
    }
}

struct Selection {
    config: Value,
    excludes: Vec<String>,
    migrations: Vec<String>,
}

#[derive(Default, Eq, PartialEq)]
struct CapturedTree {
    files: BTreeMap<String, String>,
    roles: BTreeMap<String, &'static str>,
    excluded: BTreeMap<String, &'static str>,
    compiler_inputs: BTreeMap<String, String>,
    package: Option<String>,
    entries: usize,
    bytes: usize,
}

fn path_text(path: &Path) -> Result<&str, String> {
    path.to_str().ok_or_else(|| "path is not UTF-8".into())
}

pub(crate) fn normal_root(path: PathBuf) -> Result<PathBuf, String> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) => {
            let normal = path_text(&path)?
                .strip_prefix("\\\\?\\")
                .ok_or("invalid local drive")?;
            Ok(PathBuf::from(normal))
        }
        Some(Component::Prefix(prefix)) if !matches!(prefix.kind(), Prefix::Disk(_)) => {
            Err("expected a local worktree path".into())
        }
        _ => Ok(path),
    }
}

fn exact_git_root(root: &Path) -> Result<(), String> {
    let mut git = Command::new("git");
    git.args(["--no-optional-locks", "rev-parse", "--show-toplevel"])
        .current_dir(root);
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper == "GIT" || upper.starts_with("GIT_") || upper.starts_with("GCM_") {
            git.env_remove(name);
        }
    }
    let result = git.output().map_err(|error| error.to_string())?;
    if !result.status.success() || !result.stderr.is_empty() {
        return Err("Git worktree root was unavailable".into());
    }
    let output = std::str::from_utf8(&result.stdout).map_err(|_| "Git root is not UTF-8")?;
    let observed = Path::new(output.trim_end_matches(['\r', '\n']))
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if normal_root(observed)? != root {
        return Err("expected exact Git worktree root".into());
    }
    Ok(())
}

fn regular_file(root: &Path, path: &Path) -> Result<String, String> {
    limited_file(root, path, MAX_FILE_BYTES)
}

fn limited_file(root: &Path, path: &Path, limit: u64) -> Result<String, String> {
    let error = |error: io::Error| format!("{}: {error}", path.display());
    let metadata = symlink_metadata(path).map_err(error)?;
    if !metadata.is_file() || !normal_root(path.canonicalize().map_err(error)?)?.starts_with(root) {
        return Err(format!(
            "expected a confined regular file: {}",
            path.display()
        ));
    }
    let file = File::open(path).map_err(error)?;
    let opened = file.metadata().map_err(error)?;
    if !opened.is_file() || !same_file(&metadata, &opened) {
        return Err(format!("source changed while opening: {}", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() as u64 > limit {
        return Err(format!("file exceeds capture limit: {}", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("file is not UTF-8: {}", path.display()))
}

#[cfg(unix)]
fn same_file(expected: &std::fs::Metadata, opened: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    expected.dev() == opened.dev() && expected.ino() == opened.ino()
}

#[cfg(not(unix))]
fn same_file(expected: &std::fs::Metadata, opened: &std::fs::Metadata) -> bool {
    expected.len() == opened.len() && expected.created().ok() == opened.created().ok()
}

fn selection(source: &str, root: &str) -> Result<Selection, String> {
    let ConfigProjection::Parsed(config) = project_config(source) else {
        return Err("valid legacy configuration v1 required".into());
    };
    if config.version() != ConfigVersion::V1 {
        return Err("legacy configuration v1 required".into());
    }
    let mut config = config.into_json();
    config["repositoryRoot"] = json!(root);
    let raw_strings = |name| -> Result<Vec<String>, String> {
        serde_json::from_value(config[name].clone())
            .map_err(|error| format!("invalid {name}: {error}"))
    };
    Ok(Selection {
        excludes: raw_strings("exclude")?
            .into_iter()
            .map(|pattern| pattern.replace('*', ""))
            .collect(),
        migrations: raw_strings("migrationsDirs")?
            .into_iter()
            .map(|path| {
                let normalized = path.replace('\\', "/");
                normalized
                    .strip_prefix("./")
                    .unwrap_or(&normalized)
                    .to_owned()
            })
            .collect(),
        config,
    })
}

pub(crate) fn compiler_configuration(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "package.json"
        || name == "node_modules"
        || name.ends_with(".json") && (name.starts_with("tsconfig") || name.starts_with("jsconfig"))
}

fn uninstalled_dev_dependencies(root: &Path, declarations: &Value) -> bool {
    let Some(deps) = declarations.as_object() else {
        return false;
    };
    if !root
        .join("node_modules")
        .symlink_metadata()
        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    {
        return false;
    }
    deps.iter().all(|(name, version)| {
        let Some(version) = version.as_str() else {
            return false;
        };
        let mut parts = version.split('.');
        !name.is_empty()
            && !name.starts_with('.')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
            && (0..3).all(|_| {
                parts
                    .next()
                    .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            })
            && parts.next().is_none()
    })
}

fn capture_compiler_input(
    root: &Path,
    relative: &str,
    capture: &mut CapturedTree,
    retained: bool,
) -> Result<(), String> {
    let path = root.join(relative);
    let source = regular_file(root, &path)?;
    let refused = || format!("unsupported compiler configuration: {relative}");
    let parsed: Value = serde_json::from_str(&source).map_err(|_| refused())?;
    let value = parsed.as_object().ok_or_else(refused)?;
    if relative == "package.json" {
        if value.keys().any(|key| {
            if retained && key == "devDependencies" {
                // A plain version declaration is part of the captured manifest.
                // Refuse installed packages or local links outside the capture.
                return !uninstalled_dev_dependencies(root, &value[key]);
            }
            !matches!(
                key.as_str(),
                "name" | "private" | "type" | "version" | "description"
            )
        }) || parsed["private"] != true
            || parsed["type"] != "module"
            || ["version", "description"]
                .iter()
                .any(|key| value.get(*key).is_some_and(|entry| !entry.is_string()))
        {
            return Err(refused());
        }
        let name = parsed["name"]
            .as_str()
            .filter(|name| !name.is_empty() && *name == name.trim())
            .ok_or_else(refused)?;
        capture.package = Some(name.into());
    } else {
        let options = parsed["compilerOptions"].as_object().ok_or_else(refused)?;
        if value
            .keys()
            .any(|key| !matches!(key.as_str(), "compilerOptions" | "include"))
            || parsed["include"] != json!(["src/**/*.ts"])
            || options.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "target"
                        | "module"
                        | "moduleResolution"
                        | "strict"
                        | "noEmit"
                        | "skipLibCheck"
                        | "types"
                )
            })
            || [
                ("target", "es2022"),
                ("module", "esnext"),
                ("moduleResolution", "bundler"),
            ]
            .iter()
            .any(|(key, expected)| {
                !options
                    .get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.eq_ignore_ascii_case(expected))
            })
            || parsed["compilerOptions"]["noEmit"] != true
            || parsed["compilerOptions"]["skipLibCheck"] != true
            || !parsed["compilerOptions"]["strict"].is_boolean()
            || parsed["compilerOptions"]["types"] != json!([])
        {
            return Err(refused());
        }
    }
    capture.excluded.insert(relative.into(), "unknown");
    capture
        .compiler_inputs
        .insert(path_text(&path)?.into(), source);
    Ok(())
}

fn ecmascript_whitespace(character: char) -> bool {
    matches!(character, '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn test_import(source: &str) -> bool {
    source.match_indices("from").any(|(index, token)| {
        let tail = &source[index + token.len()..];
        let next = tail.trim_start_matches(ecmascript_whitespace);
        if next.len() == tail.len() {
            return false;
        }
        let Some(module) = next.strip_prefix(['\'', '"']) else {
            return false;
        };
        ["vitest", "bun:test", "node:test"].iter().any(|name| {
            module
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with(['\'', '"']))
        })
    })
}

fn discover(
    root: &Path,
    relative: &str,
    selection: &Selection,
    depth: usize,
    capture: &mut CapturedTree,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("repository directory exceeds capture depth".into());
    }
    let directory = root.join(relative);
    if !symlink_metadata(&directory).is_ok_and(|metadata| metadata.is_dir())
        || !normal_root(
            directory
                .canonicalize()
                .map_err(|error| error.to_string())?,
        )?
        .starts_with(root)
    {
        return Err(format!("expected confined source directory: {relative}"));
    }
    for entry in directory.read_dir().map_err(|error| error.to_string())? {
        capture.entries += 1;
        if capture.entries > MAX_ENTRIES {
            return Err("repository exceeds capture entry limit".into());
        }
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "path is not UTF-8")?;
        if name.contains(['\\', ':', '\r', '\n']) {
            return Err("unsupported source path".into());
        }
        let relative = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        if name == ".git" && depth != 0 {
            return Err(format!("nested Git worktree at {relative}"));
        }
        let special = compiler_configuration(&name);
        if special && (depth != 0 || !matches!(name.as_str(), "package.json" | "tsconfig.json")) {
            return Err(format!("unsupported compiler configuration: {relative}"));
        }
        if EXCLUDED.contains(&name.as_str())
            || selection
                .excludes
                .iter()
                .any(|entry| relative.contains(entry))
        {
            continue;
        }
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_symlink() {
            return Err(format!("linked source or directory: {relative}"));
        }
        if special {
            capture_compiler_input(root, &relative, capture, false)?;
            continue;
        }
        if name == "pyproject.toml"
            || kind.is_dir()
                && relative.split('/').count() == 2
                && (relative.starts_with("packages/") || relative.starts_with("apps/"))
        {
            return Err(format!("unsupported workspace layout: {relative}"));
        }
        if kind.is_dir() {
            discover(root, &relative, selection, depth + 1, capture)?;
        } else if kind.is_file() {
            capture_file(root, &relative, &name, selection, capture)?;
        }
    }
    Ok(())
}

fn capture_file(
    root: &Path,
    relative: &str,
    name: &str,
    selection: &Selection,
    capture: &mut CapturedTree,
) -> Result<(), String> {
    let suffix = name.rsplit_once('.').map(|(_, suffix)| suffix);
    if matches!(suffix, Some("md" | "mdx" | "sql")) {
        return Err(format!("mixed producer input: {relative}"));
    }
    let Some(suffix @ ("ts" | "tsx" | "mts" | "cts")) = suffix else {
        let language = match suffix {
            Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
            Some("py") => "python",
            Some("rs") => "rust",
            _ => "unknown",
        };
        capture.excluded.insert(relative.into(), language);
        return Ok(());
    };
    if [".d.ts", ".d.mts", ".d.cts"]
        .iter()
        .any(|ending| name.ends_with(ending))
    {
        return Err(format!("unsupported declaration input: {relative}"));
    }
    if relative
        .split('/')
        .any(|part| matches!(part, "migration" | "migrations"))
        || selection
            .migrations
            .iter()
            .any(|directory| relative.starts_with(directory))
    {
        return Err(format!("unsupported migration input: {relative}"));
    }
    let absolute = root.join(relative);
    let source = regular_file(root, &absolute)?;
    capture.bytes += source.len();
    if capture.bytes > MAX_CAPTURE_BYTES {
        return Err("repository exceeds capture byte limit".into());
    }
    let stem = name.strip_suffix(suffix).unwrap_or_default();
    if stem.ends_with(".test.")
        || stem.ends_with(".spec.")
        || relative
            .split('/')
            .any(|part| matches!(part, "test" | "tests" | "__tests__"))
        || test_import(&source)
    {
        capture.roles.insert(relative.into(), "test");
    }
    capture.files.insert(path_text(&absolute)?.into(), source);
    Ok(())
}

pub fn capture_typescript_sources(
    root: &Path,
    case_sensitive: bool,
) -> Result<CapturedSources, String> {
    if !symlink_metadata(root).is_ok_and(|metadata| metadata.is_dir()) {
        return Err("expected ordinary repository directory".into());
    }
    let root = normal_root(root.canonicalize().map_err(|error| error.to_string())?)?;
    for directory in [".git", ".semctx"] {
        if !symlink_metadata(root.join(directory)).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(format!("expected ordinary {directory} directory"));
        }
    }
    exact_git_root(&root)?;
    let config_path = root.join(".semctx/config.json");
    let raw_config = regular_file(&root, &config_path)?;
    let selection = selection(&raw_config, path_text(&root)?)?;
    let mut first = CapturedTree::default();
    discover(&root, "", &selection, 0, &mut first)?;
    if first.files.is_empty() {
        return Err("no TypeScript sources".into());
    }
    let mut second = CapturedTree::default();
    discover(&root, "", &selection, 0, &mut second)?;
    if first != second || raw_config != regular_file(&root, &config_path)? {
        return Err("repository changed during source capture".into());
    }
    finish_capture(root, selection.config, case_sensitive, first, false)
}

fn finish_capture(
    root: PathBuf,
    config: Value,
    case_sensitive: bool,
    mut first: CapturedTree,
    retained: bool,
) -> Result<CapturedSources, String> {
    let mut roots = first.files.keys().cloned().collect::<Vec<_>>();
    roots.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    first.files.append(&mut first.compiler_inputs);
    Ok(CapturedSources {
        id: if retained {
            "native-ordinary-preview"
        } else {
            "legacy-typescript-source-observation"
        },
        // The repository node stores the caller's root spelling verbatim,
        // including the separator convention used in Windows CLI requests.
        cwd: if retained {
            crate::text(&config, "repositoryRoot")?.to_owned()
        } else {
            path_text(&root)?.into()
        },
        sdk_directory: "/sdk/lib",
        case_sensitive,
        roots,
        files: first.files,
        options: json!({"target":"ES2022","module":"ESNext","moduleResolution":"Bundler","allowJs":true,"jsx":"Preserve","skipLibCheck":true,"noEmit":true,"strict":false}),
        roles: first.roles,
        retained,
        qualified: false,
        config,
        excluded: first.excluded,
        package: first.package,
    })
}
