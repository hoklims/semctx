use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, Prefix};

const UNSEALED: &str = "UNSEALED";

pub fn unavailable_report(args: &[OsString]) -> Option<String> {
    let (command, root) = match args {
        [command, format] if format == "--json" => (command, Path::new(".")),
        [command, format, root_flag, root] if format == "--json" && root_flag == "--root" => {
            let root = root.to_str()?;
            if root.starts_with('-') || root.is_empty() {
                return None;
            }
            (command, Path::new(root))
        }
        _ => return None,
    };
    let kind = match command.to_str()? {
        "status" => ReportKind::Status,
        "index-health" => ReportKind::IndexHealth,
        _ => return None,
    };
    if !ordinary_path(root) || !fs::metadata(root).ok()?.is_dir() {
        return None;
    }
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

fn ordinary_path(root: &Path) -> bool {
    !root.components().any(|component| match component {
        Component::ParentDir => true,
        Component::Prefix(prefix) => {
            !root.is_absolute() || !matches!(prefix.kind(), Prefix::Disk(_))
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
