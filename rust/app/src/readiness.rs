use semctx_cli_args::parse_args;
use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, Prefix};

const UNSEALED: &str = "UNSEALED";

pub fn unavailable_report(args: &[OsString]) -> Option<String> {
    let (kind, root) = request(args)?;
    let workspace = root.join(".semctx");
    let state = match fs::symlink_metadata(&workspace) {
        Err(error) if error.kind() == ErrorKind::NotFound => WorkspaceState::Uninitialized,
        Ok(metadata) if metadata.is_dir() && configured_without_index(&workspace) => {
            WorkspaceState::Unindexed
        }
        _ => return None,
    };
    kind.render(state)
}

pub(crate) fn malformed_workspace(args: &[OsString]) -> Option<PathBuf> {
    let (_, root) = request(args)?;
    let workspace = root.components().collect::<PathBuf>().join(".semctx");
    let metadata = fs::symlink_metadata(&workspace).ok()?;
    if metadata.is_file() {
        return Some(workspace);
    }
    None
}

fn request(args: &[OsString]) -> Option<(ReportKind, &Path)> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&tokens);
    let kind = match parsed.positionals() {
        ["status"] => ReportKind::Status,
        ["index-health"] => ReportKind::IndexHealth,
        _ => return None,
    };
    if !parsed.flag_bool("json")
        || parsed
            .flags()
            .iter()
            .any(|(flag, _)| !matches!(*flag, "json" | "root" | "version"))
    {
        return None;
    }
    let root = match parsed.flag_string("root") {
        Some(path) if path.starts_with('-') || path.is_empty() => return None,
        Some(path) => Path::new(path),
        None => Path::new("."),
    };
    (ordinary_path(root) && fs::metadata(root).ok()?.is_dir()).then_some((kind, root))
}

fn configured_without_index(workspace: &Path) -> bool {
    optional_entry(workspace.join("context-packs"), |entry| entry.is_dir())
        && fs::symlink_metadata(workspace.join("config.json")).is_ok_and(|entry| entry.is_file())
        && matches!(
            fs::symlink_metadata(workspace.join("semctx.db")),
            Err(error) if error.kind() == ErrorKind::NotFound
        )
        && optional_entry(workspace.join("verification-state.json"), |entry| {
            entry.is_file()
        })
}

fn optional_entry(path: impl AsRef<Path>, valid_type: impl FnOnce(fs::Metadata) -> bool) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) => valid_type(metadata),
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

enum WorkspaceState {
    Uninitialized,
    Unindexed,
}

impl WorkspaceState {
    fn explanation(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Uninitialized => (
                "REPOSITORY_NOT_INITIALIZED",
                "no .semctx/config.json: the repository was never set up",
                "semctx setup",
            ),
            Self::Unindexed => (
                "REPOSITORY_NOT_INDEXED",
                "the repository has a configuration but no index",
                "semctx index --record",
            ),
        }
    }
}

pub(crate) fn ordinary_path(root: &Path) -> bool {
    !root.components().any(|component| match component {
        Component::ParentDir => true,
        Component::Prefix(prefix) => {
            !root.is_absolute()
                || !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        _ => false,
    })
}

enum ReportKind {
    Status,
    IndexHealth,
}

impl ReportKind {
    fn render(self, state: WorkspaceState) -> Option<String> {
        let (reason, detail, remedy) = state.explanation();
        match self {
            Self::Status => serde_json::to_string(&json!({
                "basis": "control_index_snapshot_v1",
                "canRunHighRiskControl": false,
                "explanation": [{
                    "code": reason,
                    "detail": detail,
                    "reason": reason,
                    "remedy": remedy
                }],
                "freshnessSeal": null,
                "kind": "control_freshness_status",
                "reasons": [reason],
                "schemaVersion": 1,
                "verdict": UNSEALED
            }))
            .ok(),
            Self::IndexHealth => serde_json::to_string_pretty(&json!({
                "schemaVersion": 1,
                "kind": "index_health",
                "capturedAt": null,
                "binding": { "status": "absent", "sidecarDigest": null, "workspaceDigest": null },
                "freshness": {
                    "verdict": UNSEALED,
                    "canRunHighRiskControl": false,
                    "reasons": [reason]
                },
                "coverage": {
                    "status": "insufficient",
                    "candidates": 0,
                    "selected": 0,
                    "excluded": 0,
                    "analyzed": 0,
                    "disabled": 0,
                    "unsupported": 0,
                    "failed": 0
                },
                "candidates": [],
                "capabilities": [],
                "workspace": null,
                "evaluations": { "schemaVersion": 1, "decisions": [], "reasonSummary": [] },
                "reasonSummary": ["DISCOVERY_NOT_ESTABLISHED", "CURRENT_STATE_UNSEALED"]
            }))
            .ok(),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::ordinary_path;
    use std::path::Path;

    #[test]
    fn verbatim_disk_prefix_is_an_ordinary_absolute_root() {
        assert!(ordinary_path(Path::new(r"\\?\C:\repository with spaces")));
        assert!(!ordinary_path(Path::new(r"..\repository")));
        assert!(!ordinary_path(Path::new(r"\\.\C:\repository")));
        assert!(!ordinary_path(Path::new(r"\\server\share\repository")));
        assert!(!ordinary_path(Path::new(
            r"\\?\UNC\server\share\repository"
        )));
    }
}
