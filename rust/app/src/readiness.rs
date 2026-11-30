use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, Prefix};

const MISSING_CONFIGURATION: &str = "REPOSITORY_NOT_INITIALIZED";
const UNSEALED: &str = "UNSEALED";

pub fn uninitialized_report(args: &[OsString]) -> Option<String> {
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
    match fs::symlink_metadata(root.join(".semctx")) {
        Err(error) if error.kind() == ErrorKind::NotFound => kind.render(),
        _ => None,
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
    fn render(self) -> Option<String> {
        match self {
            Self::Status => serde_json::to_string(&json!({
                "basis": "control_index_snapshot_v1",
                "canRunHighRiskControl": false,
                "explanation": [{
                    "code": MISSING_CONFIGURATION,
                    "detail": "no .semctx/config.json: the repository was never set up",
                    "reason": MISSING_CONFIGURATION,
                    "remedy": "semctx setup"
                }],
                "freshnessSeal": null,
                "kind": "control_freshness_status",
                "reasons": [MISSING_CONFIGURATION],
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
                    "reasons": [MISSING_CONFIGURATION]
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
