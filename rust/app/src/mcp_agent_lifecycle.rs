use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use semctx_config_projection::{ConfigProjection, project_config};
use semctx_index_snapshot::{
    ReadinessError, check_checkpointed_index_ready, checkpointed_database_path,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const WORKFLOW: [&str; 15] = [
    "inspect_repository",
    "semantic_check",
    "status",
    "frame_task",
    "bind_scope",
    "trace_impact",
    "authority",
    "target_propose",
    "refine",
    "change_contract",
    "implement",
    "reconcile_diff",
    "verify_change",
    "change_verify",
    "handoff",
];
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
static NON_VISIBLE_COORDINATE_CHAR: OnceLock<Option<Regex>> = OnceLock::new();

pub(crate) struct Request<'a> {
    checkpoint: &'a str,
    profile: &'a str,
    altitude: u8,
    recorded: Vec<&'a str>,
    coordinates: Vec<&'a str>,
}

impl<'a> Request<'a> {
    pub(crate) fn parse(arguments: &'a Value) -> Option<Self> {
        if arguments.as_object()?.len() != 2 {
            return None;
        }
        let request = arguments["request"].as_object()?;
        if request.len() != 7 || request.get("schemaVersion")?.as_f64()? != 1.0 {
            return None;
        }
        let checkpoint = request.get("checkpoint")?.as_str().filter(|checkpoint| {
            matches!(
                *checkpoint,
                "before_implementation_write"
                    | "after_repository_edits"
                    | "before_completion"
                    | "before_compaction"
            )
        })?;
        let profile = request
            .get("profile")?
            .as_str()
            .filter(|profile| matches!(*profile, "implementation" | "migration"))?;
        let altitude = request
            .get("requiredAltitude")?
            .as_f64()
            .filter(|value| value.fract() == 0.0 && (0.0..=6.0).contains(value))?
            as u8;
        let recorded = bounded_strings(request.get("recordedStageIds")?, WORKFLOW.len())?;
        if recorded.iter().any(|id| !WORKFLOW.contains(id)) {
            return None;
        }
        let recorded = WORKFLOW
            .into_iter()
            .filter(|stage| recorded.contains(stage))
            .collect();
        let prior = bounded_strings(request.get("priorTouchedCoordinateIds")?, 512)?;
        let observed = bounded_strings(request.get("newlyObservedTouchedCoordinateIds")?, 256)?;
        let coordinates: BTreeSet<_> = prior.into_iter().chain(observed).collect();
        if coordinates.len() > 512 || coordinates.iter().any(|id| !valid_coordinate(id)) {
            return None;
        }
        let mut coordinates: Vec<_> = coordinates.into_iter().collect();
        coordinates.sort_unstable_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
        Some(Self {
            checkpoint,
            profile,
            altitude,
            recorded,
            coordinates,
        })
    }

    pub(crate) fn evaluate(self, root: &Path) -> Result<Value, RepositoryError> {
        let state = repository_state(root)?;
        let non_semctx = state == "non_semctx";
        let low_altitude = self.checkpoint == "before_implementation_write" && self.altitude < 2;
        let applicable = !non_semctx && !low_altitude;
        let required = if applicable {
            self.required_stages()
        } else {
            Vec::new()
        };
        let missing: Vec<_> = required
            .iter()
            .copied()
            .filter(|stage| !self.recorded.contains(stage))
            .collect();
        let mut reasons = Vec::new();
        if non_semctx {
            reasons.push("NON_SEMCTX_REPOSITORY");
        }
        if low_altitude && !non_semctx {
            reasons.push("BELOW_L2_CHECKPOINT_THRESHOLD");
        }
        if state == "semctx_unready" {
            reasons.push("SEMCTX_REPOSITORY_UNREADY");
        }
        if !missing.is_empty() {
            reasons.push("REQUIRED_STAGE_NOT_RECORDED");
        }
        let verdict = if !applicable {
            "NO_OP"
        } else if missing.is_empty() {
            "RECORDED"
        } else {
            "INCOMPLETE"
        };
        let mut report = json!({
            "schemaVersion": 1,
            "kind": "agent_lifecycle_report",
            "checkpoint": self.checkpoint,
            "profile": self.profile,
            "requiredAltitude": self.altitude,
            "applicability": if applicable { "eligible" } else { "not_applicable" },
            "repositoryState": state,
            "stagePresenceVerdict": verdict,
            "stageOutcomesEvaluated": false,
            "admissibility": "not_evaluated",
            "reasonCodes": reasons,
            "requiredStageIds": required,
            "recordedStageIds": if applicable { self.recorded } else { Vec::new() },
            "missingStageIds": missing,
            "accumulatedTouchedCoordinateIds": if applicable { self.coordinates } else { Vec::new() },
            "touchEvidence": "caller_observed_advisory",
            "accumulationSemantics": "stateless_caller_reinjected_unbound",
            "enforcementMode": "shadow",
            "blockingEnabled": false,
            "executionAuthority": "none",
            "sourceContentCollected": false
        });
        let canonical =
            semctx_canonical::canonical_json(&report).map_err(|_| RepositoryError::Internal)?;
        let mut digest = Sha256::new();
        digest.update(b"semctx.agent-lifecycle-report.v1\0");
        digest.update(canonical.as_bytes());
        report["reportHash"] = json!(format!("sha256:{:x}", digest.finalize()));
        Ok(report)
    }

    fn required_stages(&self) -> Vec<&'static str> {
        match self.checkpoint {
            "before_implementation_write" => WORKFLOW[..10]
                .iter()
                .copied()
                .filter(|stage| self.profile == "migration" || *stage != "target_propose")
                .collect(),
            "before_completion" => WORKFLOW[11..14].to_vec(),
            "before_compaction" => vec!["handoff"],
            _ => Vec::new(),
        }
    }
}

fn bounded_strings(value: &Value, limit: usize) -> Option<Vec<&str>> {
    let values = value.as_array().filter(|values| values.len() <= limit)?;
    values.iter().map(Value::as_str).collect()
}

fn valid_coordinate(id: &str) -> bool {
    id.encode_utf16().count() <= 512
        && id == id.trim_matches(crate::mcp_read_only::ecmascript_trim_character)
        && id
            .strip_prefix("repo:")
            .or_else(|| id.strip_prefix("semantic:"))
            .is_some_and(|suffix| !suffix.is_empty())
        && NON_VISIBLE_COORDINATE_CHAR
            .get_or_init(|| Regex::new(r"[\p{C}\p{Zl}\p{Zp}]").ok())
            .as_ref()
            .is_some_and(|pattern| !pattern.is_match(id))
}

pub(crate) enum RepositoryError {
    InvalidRoot,
    ConfigInvalid,
    Internal,
}

#[derive(PartialEq, Eq)]
enum EntryKind {
    Missing,
    Directory,
    Other,
}

fn path_kind(path: &Path) -> Result<EntryKind, RepositoryError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(EntryKind::Directory),
        Ok(_) => Ok(EntryKind::Other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(EntryKind::Missing),
        Err(_) => Err(RepositoryError::Internal),
    }
}

fn repository_state(root: &Path) -> Result<&'static str, RepositoryError> {
    if path_kind(root)? != EntryKind::Directory {
        return Err(RepositoryError::InvalidRoot);
    }
    let workspace = root.join(".semctx");
    let config = workspace.join("config.json");
    let configuration = path_kind(&config)?;
    let semantic = path_kind(&workspace.join("semantic"))?;
    if configuration == EntryKind::Missing && semantic != EntryKind::Directory {
        return Ok("non_semctx");
    }

    let path_check = checkpointed_database_path(root);
    if matches!(path_check, Err(ReadinessError::ConfigInvalid)) {
        return Err(RepositoryError::ConfigInvalid);
    }
    if configuration != EntryKind::Missing {
        let mut source = String::new();
        fs::File::open(&config)
            .and_then(|file| file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut source))
            .map_err(|_| RepositoryError::ConfigInvalid)?;
        if source.len() as u64 > MAX_CONFIG_BYTES
            || !matches!(project_config(&source), ConfigProjection::Parsed(_))
        {
            return Err(RepositoryError::ConfigInvalid);
        }
    }
    let readiness = path_check.and_then(|_| check_checkpointed_index_ready(root));
    match readiness {
        Ok(()) => Ok("semctx_ready"),
        Err(ReadinessError::ConfigNotFound | ReadinessError::RepoNotIndexed) => {
            Ok("semctx_unready")
        }
        Err(ReadinessError::ConfigInvalid) => Err(RepositoryError::ConfigInvalid),
        _ => Err(RepositoryError::Internal),
    }
}
