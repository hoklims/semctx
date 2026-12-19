#[path = "init/gitignore.rs"]
pub(crate) mod gitignore;
#[cfg(unix)]
#[path = "init/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "init/windows.rs"]
mod platform;
#[cfg(all(unix, feature = "init-preset-dry-run-preview"))]
#[path = "init/preset_preview.rs"]
mod preset_preview;
#[path = "init/workspaces.rs"]
pub(crate) mod workspaces;

#[cfg(all(
    windows,
    feature = "native-only",
    feature = "windows-semantic-handoff-preview"
))]
pub(crate) use platform::{
    Repository as WindowsRepositoryAnchor, open_directory as open_windows_directory,
};

#[cfg(all(
    windows,
    feature = "native-only",
    any(
        feature = "windows-semantic-handoff-preview",
        feature = "native-analysis-preview"
    )
))]
pub(crate) use platform::publish_new as publish_new_windows_file;

use serde_json::{Value, json};
use std::error::Error;
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::{Component, Path, PathBuf};

const DEFAULT_POLICY: &str = include_str!("../../../packages/core/src/config-defaults-v1.json");

#[cfg(feature = "native-only")]
pub(crate) struct SetupScaffold<'a> {
    pub policy: &'a str,
    pub templates: &'a [(String, String)],
    pub gitignore_before: Option<&'a str>,
    pub gitignore_after: Option<&'a str>,
}

#[cfg(feature = "native-only")]
pub(crate) use platform::publish_setup_scaffold;

#[cfg(feature = "native-only")]
pub(crate) use platform::publish_setup_scaffold_with_progress;

#[cfg(feature = "native-only")]
pub(crate) enum SetupScaffoldPhase {
    Started,
    Configured,
}

#[cfg(feature = "native-only")]
#[derive(Debug)]
pub(crate) enum SetupSemanticConflict {
    Linked,
    NotDirectory,
}

#[cfg(feature = "native-only")]
impl std::fmt::Display for SetupSemanticConflict {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str(match self {
            Self::Linked => "semantic model symlinks are unsupported",
            Self::NotDirectory => "semantic model entry must be a directory",
        })
    }
}

#[cfg(feature = "native-only")]
impl std::error::Error for SetupSemanticConflict {}

#[cfg(all(any(unix, windows), feature = "native-only"))]
pub(crate) use platform::semantic_scaffold;

#[cfg(all(any(unix, windows), feature = "native-only"))]
pub(crate) enum SemanticScaffoldOutcome {
    LinkedWorkspace,
    Completed(&'static str),
    Failed(std::io::Error),
}

#[cfg(feature = "native-only")]
pub(crate) fn setup_policy() -> Option<String> {
    let policy: Value = serde_json::from_str(DEFAULT_POLICY).ok()?;
    Some(format!("{policy:#}\n"))
}

const DETECTION: &[(&str, &[&str], &str)] = &[
    ("typescript", &["tsconfig.json"], "TypeScript config :"),
    ("python", &["pyproject.toml"], "Python manifest   :"),
    ("packageJson", &["package.json"], "package.json      :"),
    ("docs", &["docs"], "docs/             :"),
    ("migrations", &["migrations"], "migrations/       :"),
    (
        "tests",
        &["test", "tests", "__tests__"],
        "tests             :",
    ),
];

pub(crate) enum Outcome {
    Initialized {
        payload: Value,
        json: bool,
    },
    #[cfg(all(unix, feature = "init-preset-dry-run-preview"))]
    Preview(Value),
    Invalid {
        message: &'static str,
        details: Value,
    },
    Failed(String),
}

impl Outcome {
    pub(crate) fn write(self) -> i32 {
        match self {
            #[cfg(all(unix, feature = "init-preset-dry-run-preview"))]
            Self::Preview(payload) => {
                println!("{payload:#}");
                0
            }
            Self::Initialized {
                payload,
                json: true,
            } => {
                println!("{payload:#}");
                0
            }
            Self::Initialized {
                payload,
                json: false,
            } => {
                let root = payload["root"].as_str().unwrap_or_default();
                if payload["alreadyInitialized"] == true {
                    println!(
                        "{} re-initialised existing .semctx/ (config rewritten, data preserved)",
                        paint("WARN", 33)
                    );
                } else {
                    println!("{} initialised .semctx/ at {root}", paint("OK", 32));
                }
                println!("\n{}", paint("Detected", 1));
                for (key, _, label) in DETECTION {
                    let status = if payload["detected"][key] == true {
                        paint("yes", 32)
                    } else {
                        paint("no", 2)
                    };
                    println!("  {label} {status}");
                }
                println!("\n{}", paint("Next: semctx index", 2));
                0
            }
            Self::Invalid { message, details } => {
                eprintln!("{} [CONFIG_INVALID] {message}", paint("ERROR", 31));
                println!("{}", paint(&format!("{details:#}"), 2));
                1
            }
            Self::Failed(message) => {
                eprintln!("{} Error: {message}", paint("ERROR", 31));
                1
            }
        }
    }
}

fn paint(text: &str, code: u8) -> String {
    if std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<Outcome> {
    let utf8: Vec<_> = args.iter().map(|arg| arg.to_str()).collect::<Option<_>>()?;
    let parsed = semctx_cli_args::parse_args(&utf8);
    #[cfg(all(unix, feature = "init-preset-dry-run-preview"))]
    if let Some(outcome) = preset_preview::run(&parsed) {
        return Some(outcome);
    }
    if parsed.positionals() != ["init"]
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let root = match parsed.flag_string("root") {
        Some(path) if !path.is_empty() && !path.starts_with('-') => PathBuf::from(path),
        Some(_) => return None,
        None => std::env::current_dir().ok()?,
    };
    platform::run(&root, parsed.flag_bool("json"))
}

fn init_report(
    received_root: &Path,
    canonical_root: &Path,
    already_initialized: bool,
    mut exists: impl FnMut(&str) -> bool,
) -> Option<(String, Value)> {
    let policy = serde_json::from_str::<Value>(DEFAULT_POLICY).ok()?;
    let disk_policy = format!("{policy:#}\n");
    let mut config = serde_json::Map::new();
    config.insert("repositoryRoot".to_owned(), json!(canonical_root.to_str()?));
    config.extend(policy.as_object()?.clone());
    let detected: serde_json::Map<_, _> = DETECTION
        .iter()
        .map(|(key, names, _)| {
            let exists = names.iter().any(|name| exists(name));
            ((*key).to_owned(), json!(exists))
        })
        .collect();
    let payload = json!({
        "initialized": true,
        "alreadyInitialized": already_initialized,
        "root": received_root.to_str()?,
        "detected": detected,
        "config": config,
    });
    Some((disk_policy, payload))
}

fn workspace_refusal(root: &Path, linked: bool) -> Outcome {
    let path = display_path(root, ".semctx");
    if linked {
        Outcome::Invalid {
            message: "linked .semctx entries are unsupported",
            details: json!({"path": path}),
        }
    } else {
        Outcome::Invalid {
            message: "workspace entry must be a directory",
            details: json!({"path": path, "expected": "directory"}),
        }
    }
}

fn completed(
    root: &Path,
    json: bool,
    payload: Value,
    result: Result<Option<&'static str>, Box<dyn Error>>,
) -> Outcome {
    match result {
        Ok(Some(message)) => Outcome::Invalid {
            message,
            details: json!({"path": display_path(root, ".gitignore")}),
        },
        Ok(None) => Outcome::Initialized { payload, json },
        Err(error) => Outcome::Failed(error.to_string()),
    }
}

fn git_top_level(root: &Path) -> Option<PathBuf> {
    let output = semctx_git_observation::git_output(
        root,
        &["--no-optional-locks", "rev-parse", "--show-toplevel"],
        16 * 1024,
    )
    .ok()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return None;
    }
    let path = std::str::from_utf8(&output.stdout)
        .ok()?
        .strip_suffix('\n')?;
    #[cfg(windows)]
    let path = path.strip_suffix('\r').unwrap_or(path);
    Some(PathBuf::from(path))
}

fn display_path(root: &Path, leaf: &str) -> PathBuf {
    let mut joined = PathBuf::new();
    for component in root.join(leaf).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match joined.components().next_back() {
                Some(Component::Normal(_)) => {
                    joined.pop();
                }
                Some(Component::RootDir) => {}
                _ => joined.push(component.as_os_str()),
            },
            _ => joined.push(component.as_os_str()),
        }
    }
    joined
}
