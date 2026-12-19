#[path = "setup_native/mcp.rs"]
pub(crate) mod mcp;

#[cfg(feature = "native-only")]
#[path = "setup_native/write.rs"]
mod write;

use crate::init::gitignore;
use semctx_cli_args::parse_args;
use semctx_setup_selection::{
    AnalysisOutcome, DiscoveryCandidate, DiscoveryObservation, SelectedFile, SelectionDecision,
    SetupSelectionConfig, summarize_setup_selection,
};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
#[cfg(unix)]
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

const EXCLUDED_SEGMENTS: &[&str] = &[
    "node_modules",
    ".git",
    ".semctx",
    "dist",
    "build",
    "coverage",
    ".turbo",
    ".next",
];
const EXCLUDED_SUBSTRINGS: &[&str] = &["node_modules", "dist", ".semctx", ".git", "coverage"];
const DEFAULT_V2_EXCLUDES: &[&str] = &["node_modules", "dist", ".semctx", ".git", "coverage"];
const MAX_TREE_ENTRIES: usize = 10_000;
const MAX_SELECTED_BYTES: u64 = 16 * 1024 * 1024;
const SCAFFOLD_FILES: &str = include_str!("../../assets/scaffold-files.json");

pub(crate) fn templates() -> Option<Vec<(String, String)>> {
    let files: serde_json::Map<String, Value> = serde_json::from_str(SCAFFOLD_FILES).ok()?;
    files
        .into_iter()
        .map(|(name, contents)| {
            let stem = name.strip_suffix(".sem")?;
            if stem.is_empty() || !stem.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                return None;
            }
            Some((name, contents.as_str()?.to_owned()))
        })
        .collect()
}

fn parse_options(args: &[OsString]) -> Option<(semctx_cli_args::ParsedArgs<'_>, PathBuf)> {
    let tokens = args
        .iter()
        .map(|token| token.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&tokens);
    if args.positionals() != ["setup"]
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, value)| {
            !matches!(*name, "dry-run" | "root" | "json" | "workers" | "polyglot")
                || (*name == "polyglot" && *value != semctx_cli_args::FlagValue::Present)
        })
    {
        return None;
    }
    if args.flags().iter().any(|(name, _)| *name == "workers")
        && !matches!(
            args.flag_string("workers"),
            Some("auto" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8")
        )
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(path) if !path.is_empty() && !path.starts_with('-') => PathBuf::from(path),
        Some(_) => return None,
        None => std::env::current_dir().ok()?,
    };
    Some((args, root))
}

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let (args, root) = parse_options(args)?;
    let polyglot = args.flag_bool("polyglot");
    if !args.flag_bool("json") {
        if args.flags().iter().any(|(name, value)| {
            !matches!(*name, "dry-run" | "root" | "polyglot" | "workers")
                || (*name == "root" && !matches!(value, semctx_cli_args::FlagValue::Text(_)))
                || (*name == "polyglot" && *value != semctx_cli_args::FlagValue::Present)
        }) {
            return None;
        }
        if args.flag_bool("dry-run") {
            return render_text_dry_run(&root, polyglot);
        }
        #[cfg(all(any(unix, windows), feature = "native-only"))]
        {
            let workers = match args.flag_string("workers") {
                None => json!(1),
                Some("auto") => json!("auto"),
                Some(workers) => json!(workers.parse::<u8>().ok()?),
            };
            return write::run_text_with_polyglot(root, workers, polyglot);
        }
        #[cfg(not(all(any(unix, windows), feature = "native-only")))]
        return None;
    }
    let (report, code) = plan_or_write(&args, root)?;
    if !report.is_null() {
        println!("{report:#}");
    }
    Some(code)
}

#[cfg(all(unix, feature = "native-only"))]
pub(crate) fn json_report(args: &[OsString]) -> Option<(Value, i32)> {
    let (args, root) = parse_options(args)?;
    args.flag_bool("json").then_some(())?;
    plan_or_write(&args, root)
}

fn plan_or_write(args: &semctx_cli_args::ParsedArgs<'_>, root: PathBuf) -> Option<(Value, i32)> {
    let polyglot = args.flag_bool("polyglot");
    if args.flag_bool("dry-run") {
        return plan_fresh(&root, polyglot);
    }
    #[cfg(feature = "native-only")]
    {
        let workers = match args.flag_string("workers") {
            None => json!(1),
            Some("auto") => json!("auto"),
            Some(workers) => json!(workers.parse::<u8>().ok()?),
        };
        write::run_setup_with_polyglot(root, workers, polyglot)
    }
    #[cfg(not(feature = "native-only"))]
    None
}

fn render_text_dry_run(root: &Path, polyglot: bool) -> Option<i32> {
    let (plan, code) = plan_fresh(root, polyglot)?;
    let color = crate::index_v2_shared::color_enabled();
    let paint = |text: &str, code| crate::index_v2_shared::paint(text, code, color);
    let dot = paint("·", 2);
    let heading = paint(&format!("semctx setup  {dot}  {}", root.display()), 1);
    if plan["kind"] == "setup_conflict" {
        let conflict = &plan["conflict"];
        let message = conflict["message"].as_str()?;
        if message != "workspace entry must be a directory"
            && message != "linked .semctx entries are unsupported"
            && message != "unsupported workspace glob pattern in setup dry-run"
        {
            return None;
        }
        println!("\n{heading}");
        eprintln!("{} [CONFIG_INVALID] {message}", paint("ERROR", 31));
        println!("{}", paint(&format!("{:#}", conflict["details"]), 2));
        return Some(code);
    }
    let selected = plan["selection"]["selectedFiles"].as_u64()?;
    if selected == 0
        || plan["selection"]["selectedByLanguage"]["sql"].as_u64()? != selected
        || plan["scope"]["counts"]["observed"] != 0
    {
        return None;
    }
    semctx_verification_state_native::capture_clean_git_state(root).ok()?;
    let changes = plan["plannedChanges"].as_array()?.len();
    println!("\n{heading}");
    println!("{}", paint("  config    create", 2));
    println!(
        "{}",
        paint(&format!("  semantic  {changes} tracked change(s)"), 2)
    );
    println!("{}", paint("  index     not run (dry-run)", 2));
    println!("  scope     observed TS/Python: 0 selected, 0 excluded, 0 unavailable");
    println!(
        "{}",
        paint(
            "  Observed selection only; excluded files were not read and this does not establish semantic coverage or task readiness.",
            2
        )
    );
    println!("{} setup plan is ready; nothing written", paint("OK", 32));
    Some(code)
}

fn plan_fresh(root: &Path, polyglot: bool) -> Option<(Value, i32)> {
    plan_fresh_inner(root, polyglot)
}

/// Check only structural workspace/gitignore conflicts (independent of dry-run
/// workspace-glob preview admission) so `setup --polyglot` apply can still run
/// the real extractor on exotic workspace globs.
#[cfg(feature = "native-only")]
pub(super) fn plan_fresh_structural_conflict(root: &Path, polyglot: bool) -> Option<(Value, i32)> {
    if !fs::symlink_metadata(root).ok()?.is_dir()
        || root
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return None;
    }
    let workspace = entry_path(root, ".semctx");
    match fs::symlink_metadata(&workspace) {
        Ok(metadata) if metadata.is_symlink() => {
            return Some(conflict(
                root,
                "linked .semctx entries are unsupported",
                json!({"path":workspace}),
            ));
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Some(conflict(
                root,
                "workspace entry must be a directory",
                json!({"path":workspace, "expected":"directory"}),
            ));
        }
        Ok(_) => {
            if polyglot
                && let Ok(config) = read_regular(&workspace.join("config.json"), 1024 * 1024)
                && let Ok(parsed) = serde_json::from_str::<Value>(&config)
                && parsed["version"] == 1
            {
                return Some((mcp::polyglot_v1_refusal(root), 1));
            }
            return None;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return None,
    }
    let gitignore = entry_path(root, ".gitignore");
    match fs::symlink_metadata(&gitignore) {
        Ok(metadata) if metadata.is_symlink() => Some(conflict(
            root,
            "a linked .gitignore is unsupported",
            json!({"path":gitignore}),
        )),
        Ok(metadata) if !metadata.is_file() => Some(conflict(
            root,
            ".gitignore must be a regular file",
            json!({"path":gitignore}),
        )),
        _ => None,
    }
}

fn plan_fresh_inner(root: &Path, polyglot: bool) -> Option<(Value, i32)> {
    if !fs::symlink_metadata(root).ok()?.is_dir()
        || root
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return None;
    }
    let workspace = entry_path(root, ".semctx");
    match fs::symlink_metadata(&workspace) {
        Ok(metadata) if metadata.is_symlink() => {
            return Some(conflict(
                root,
                "linked .semctx entries are unsupported",
                json!({"path":workspace}),
            ));
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Some(conflict(
                root,
                "workspace entry must be a directory",
                json!({"path":workspace, "expected":"directory"}),
            ));
        }
        Ok(_) => {
            if polyglot
                && let Ok(config) = read_regular(&workspace.join("config.json"), 1024 * 1024)
                && let Ok(parsed) = serde_json::from_str::<Value>(&config)
                && parsed["version"] == 1
            {
                return Some((mcp::polyglot_v1_refusal(root), 1));
            }
            return None;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return None,
    }
    let gitignore = entry_path(root, ".gitignore");
    let ignore_action = match fs::symlink_metadata(&gitignore) {
        Ok(metadata) if metadata.is_symlink() => {
            return Some(conflict(
                root,
                "a linked .gitignore is unsupported",
                json!({"path":gitignore}),
            ));
        }
        Ok(metadata) if !metadata.is_file() => {
            return Some(conflict(
                root,
                ".gitignore must be a regular file",
                json!({"path":gitignore}),
            ));
        }
        Ok(_) => {
            let contents = read_regular(&gitignore, 1024 * 1024).ok()?;
            let changed = if polyglot {
                gitignore::compute_gitignore_preserving_ignore_all(&contents).1
            } else {
                gitignore::compute_gitignore(&contents).1
            };
            if changed { "update" } else { "present" }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => "create",
        Err(_) => return None,
    };
    let workspace_selection = crate::init::workspaces::setup_workspace_selection(root, polyglot);
    if polyglot
        && let Some(pattern) = workspace_selection
            .include
            .iter()
            .chain(workspace_selection.exclude.iter())
            .find(|pattern| crate::init::workspaces::compile_glob(pattern).is_none())
    {
        return Some(conflict(
            root,
            "unsupported workspace glob pattern in setup dry-run",
            json!({"pattern": pattern}),
        ));
    }
    let discovery = discover_with_polyglot(root, polyglot, &workspace_selection).ok()?;
    let has_cargo = polyglot && workspace_selection.has_cargo;
    let projection = selection_with_polyglot(&discovery, polyglot, has_cargo);
    let paths = templates()?
        .into_iter()
        .map(|(name, _)| format!(".semctx/semantic/{name}"))
        .collect::<Vec<_>>();
    let mut changes = vec![".semctx/config.json"];
    changes.extend(paths.iter().map(String::as_str));
    if ignore_action != "present" {
        changes.push(".gitignore");
    }
    let semantic_files: Vec<_> = paths
        .iter()
        .map(|file| json!({"file": file, "action":"create"}))
        .collect();
    let source_files = projection["selectedByLanguage"]["typescript"].clone();
    Some((
        json!({
            "schemaVersion": 1, "kind": "setup_plan", "scope": projection["scope"],
            "repositoryRoot": root, "alreadyInitialized": false, "polyglot": polyglot,
            "config": {"action":"create", "version": if polyglot { 2 } else { 1 }, "mode": if polyglot { "glob" } else { "legacy" }},
            "semantic": {"files":semantic_files, "gitignore":ignore_action},
            "selection": {
                "sourceFiles":source_files, "selectedFiles":projection["selectedFiles"],
                "selectedByLanguage":projection["selectedByLanguage"], "excluded":projection["excluded"],
                "disabled":projection["disabled"], "unsupported":projection["unsupported"], "failed":projection["failed"]
            },
            "plannedChanges":changes, "index":{"status":"not-run","reason":"dry-run"},
            "analysisReady":"unknown", "setupReady":"unknown", "verdict":"SETUP_PLANNED", "preset":null
        }),
        0,
    ))
}

fn selection(discovery: &DiscoveryObservation) -> Value {
    selection_with_polyglot(discovery, false, false)
}

fn selection_with_polyglot(
    discovery: &DiscoveryObservation,
    polyglot: bool,
    include_rust: bool,
) -> Value {
    summarize_setup_selection(
        &SetupSelectionConfig {
            version: if polyglot { 2 } else { 1 },
            languages: if polyglot {
                let mut langs: std::collections::HashMap<String, String> =
                    ["typescript", "python", "markdown", "sql"]
                        .into_iter()
                        .map(|language| (language.to_owned(), "on".to_owned()))
                        .collect();
                if include_rust {
                    langs.insert("rust".to_owned(), "on".to_owned());
                }
                langs
            } else {
                Default::default()
            },
        },
        discovery,
    )
}

fn entry_path(root: &Path, name: &str) -> PathBuf {
    root.components()
        .filter(|part| !matches!(part, Component::CurDir))
        .collect::<PathBuf>()
        .join(name)
}

fn conflict(root: &Path, message: &str, details: Value) -> (Value, i32) {
    (
        json!({
            "schemaVersion": 1, "kind":"setup_conflict", "repositoryRoot":root,
            "conflict":{"code":"CONFIG_INVALID","message":message,"details":details},
            "plannedChanges":[], "index":{"status":"not-run","reason":"workspace-conflict"},
            "analysisReady":"unknown","setupReady":false,"verdict":"SETUP_REFUSED","preset":null
        }),
        1,
    )
}

fn discover(root: &Path) -> io::Result<DiscoveryObservation> {
    let selection = crate::init::workspaces::setup_workspace_selection(root, false);
    discover_with_polyglot(root, false, &selection)
}

fn compile_glob_list(patterns: impl Iterator<Item = String>) -> io::Result<Vec<regex::Regex>> {
    patterns
        .map(|pattern| crate::init::workspaces::compile_glob(&pattern).ok_or_else(unsupported))
        .collect()
}

struct PolyglotMatchers {
    includes: Vec<regex::Regex>,
    excludes: Vec<regex::Regex>,
    has_cargo: bool,
}

impl PolyglotMatchers {
    fn from_selection(selection: &crate::init::workspaces::WorkspaceSelection) -> io::Result<Self> {
        let includes = compile_glob_list(selection.include.iter().cloned())?;
        let excludes = compile_glob_list(
            DEFAULT_V2_EXCLUDES
                .iter()
                .map(|entry| (*entry).to_owned())
                .chain(selection.exclude.iter().cloned()),
        )?;
        Ok(Self {
            includes,
            excludes,
            has_cargo: selection.has_cargo,
        })
    }

    fn classify(
        &self,
        relative: &str,
        language: &str,
    ) -> (bool, Option<AnalysisOutcome>, &'static str) {
        let included =
            !self.includes.is_empty() && self.includes.iter().any(|re| re.is_match(relative));
        let excluded = self.excludes.iter().any(|re| re.is_match(relative));
        if !included || excluded {
            return (
                false,
                Some(AnalysisOutcome::NotApplicable),
                if excluded {
                    "EXCLUDE_MATCH"
                } else {
                    "INCLUDE_MISS"
                },
            );
        }
        let enabled = matches!(language, "typescript" | "python" | "markdown" | "sql")
            || (self.has_cargo && language == "rust");
        if enabled {
            (true, None, "SELECTED")
        } else {
            (
                false,
                Some(AnalysisOutcome::Unsupported),
                "LANGUAGE_UNSUPPORTED",
            )
        }
    }
}

fn discover_with_polyglot(
    root: &Path,
    polyglot: bool,
    workspace_selection: &crate::init::workspaces::WorkspaceSelection,
) -> io::Result<DiscoveryObservation> {
    let polyglot_matchers = polyglot
        .then(|| PolyglotMatchers::from_selection(workspace_selection))
        .transpose()?;
    let mut observed = DiscoveryObservation {
        files: Vec::new(),
        candidates: Vec::new(),
    };
    let mut remaining = MAX_TREE_ENTRIES;
    let mut selected_bytes = MAX_SELECTED_BYTES;
    let mut pending = vec![(String::new(), root.to_path_buf())];
    while let Some((prefix, directory)) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            remaining = remaining.checked_sub(1).ok_or_else(unsupported)?;
            let entry = entry?;
            let name = entry.file_name();
            let name = name
                .to_str()
                .filter(|part| !part.contains(['\\', ':']))
                .ok_or_else(unsupported)?;
            let skip_segment = EXCLUDED_SEGMENTS.contains(&name)
                || (!polyglot && EXCLUDED_SUBSTRINGS.iter().any(|part| name.contains(part)));
            if skip_segment {
                continue;
            }
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                match fs::symlink_metadata(entry.path().join(".git")) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                    _ => return Err(unsupported()),
                }
                pending.push((format!("{relative}/"), entry.path()));
                continue;
            }
            if !kind.is_file() {
                return Err(unsupported());
            }
            let language = language(name);
            let (selected, selection_decision, analysis_outcome, reason) =
                if let Some(matchers) = &polyglot_matchers {
                    let (selected, outcome, reason) = matchers.classify(&relative, language);
                    let decision =
                        if selected || matches!(outcome, Some(AnalysisOutcome::Unsupported)) {
                            SelectionDecision::Selected
                        } else {
                            SelectionDecision::Excluded
                        };
                    (selected, decision, outcome, reason)
                } else {
                    let selected = matches!(language, "typescript" | "markdown" | "sql");
                    (
                        selected,
                        if selected {
                            SelectionDecision::Selected
                        } else {
                            SelectionDecision::Excluded
                        },
                        (!selected).then_some(AnalysisOutcome::NotApplicable),
                        if selected {
                            "SELECTED"
                        } else {
                            "LEGACY_UNSUPPORTED_EXTENSION"
                        },
                    )
                };
            if selected {
                let source = read_regular(&entry.path(), selected_bytes)?;
                selected_bytes -= source.len() as u64;
                observed.files.push(SelectedFile {
                    rel_path: relative.clone(),
                    language: language.to_owned(),
                });
            }
            observed.candidates.push(DiscoveryCandidate {
                rel_path: relative,
                language: language.to_owned(),
                selection_decision,
                analysis_outcome,
                reason: reason.to_owned(),
            });
        }
    }
    observed
        .files
        .sort_by(|left, right| left.rel_path.cmp(&right.rel_path));
    observed
        .candidates
        .sort_by(|left, right| left.rel_path.cmp(&right.rel_path));
    Ok(observed)
}

fn language(file: &str) -> &'static str {
    match file.rsplit_once('.').map(|(_, extension)| extension) {
        Some("ts" | "tsx" | "mts" | "cts") => "typescript",
        Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
        Some("py") => "python",
        Some("rs") => "rust",
        Some("md" | "mdx") => "markdown",
        Some("sql") => "sql",
        _ => "unknown",
    }
}

fn unsupported() -> io::Error {
    io::Error::other("outside native setup planning scope")
}

pub(crate) fn read_regular(path: &Path, limit: u64) -> io::Result<String> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        File::from(open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?)
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x0020_0000)
            .open(path)?;
        if file.metadata()?.file_attributes() & 0x0000_0400 != 0 {
            return Err(unsupported());
        }
        file
    };
    if !file.metadata()?.is_file() {
        return Err(unsupported());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(unsupported());
    }
    String::from_utf8(bytes).map_err(io::Error::other)
}
