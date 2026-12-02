use semctx_canonical::{canonical_json, digest_canonical};
use semctx_cli_args::parse_args;
use semctx_index_health_projection::project_index_health_data;
use semctx_index_publication::{
    IndexedInputs, ObservedInputs, SealInput, assemble_seal, observe_clean_status,
    observe_empty_model,
};
use semctx_index_snapshot::{
    IndexHealthSnapshot, decode_sql_facts, read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::path::Path;

const CLEAN_WORKING_DIFF: &str =
    "sha256:21dba70935f8f14f59199087ee440e16bec5dc567d8449b2cedf0c59c592abb1";
const REMEDY: &str = "semctx index --record";

type Failure = Box<dyn std::error::Error>;

pub(crate) fn run(args: &[OsString]) -> Option<(String, i32)> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let [command @ ("status" | "index-health")] = args.positionals() else {
        return None;
    };
    if !args.flag_bool("json") || !args.duplicate_flags().is_empty() {
        return None;
    }
    let flags = args.flags();
    let has = |name| flags.iter().any(|(key, _)| *key == name);
    if flags.iter().any(|(flag, _)| match *flag {
        "json" | "root" => false,
        "summary" | "section" | "cursor" | "limit" => *command != "index-health",
        _ => true,
    }) {
        return None;
    }
    let root = Path::new(if has("root") {
        args.flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))?
    } else {
        "."
    });
    let mut request = json!({});
    let project = has("summary") || has("section");
    if has("summary") && (!args.flag_bool("summary") || has("section")) {
        return None;
    }
    if has("section") {
        request["section"] = json!(args.flag_string("section")?);
    }
    if has("cursor") {
        request["cursor"] = json!(
            args.flag_string("cursor")
                .filter(|cursor| !cursor.is_empty())?
        );
    }
    if has("limit") {
        let limit = args
            .flag_string("limit")
            .filter(|limit| !limit.is_empty() && limit.bytes().all(|byte| byte.is_ascii_digit()))?
            .parse::<u64>()
            .ok()?;
        request["limit"] = json!(limit);
    }
    if !has("section") && (has("cursor") || has("limit")) {
        return None;
    }
    let (status, plane) = assess(root, &tool_version()?).ok()?;
    if *command == "index-health" {
        let health = index_health(&status, &plane).ok()?;
        let exit = match health["coverage"]["status"].as_str()? {
            "complete" => 0,
            "partial" => 2,
            _ => 3,
        };
        let rendered = if project {
            let projected = project_index_health_data(health, request).ok()?;
            canonical_json(projected.get("report")?).ok()?
        } else {
            serde_json::to_string_pretty(&health).ok()?
        };
        return Some((rendered, exit));
    }
    let exit = if status["canRunHighRiskControl"] == true {
        0
    } else {
        3
    };
    Some((canonical_json(&status).ok()?, exit))
}

fn tool_version() -> Option<String> {
    let package: Value =
        serde_json::from_str(include_str!("../../../packages/app-services/package.json")).ok()?;
    Some(format!(
        "{}@{}",
        package["name"].as_str()?,
        package["version"].as_str()?
    ))
}

pub(crate) fn mcp_status(root: &Path) -> Option<Value> {
    Some(assess(root, &tool_version()?).ok()?.0)
}

pub(crate) fn mcp_index_health(root: &Path) -> Option<Value> {
    let (status, plane) = assess(root, &tool_version()?).ok()?;
    index_health(&status, &plane).ok()
}

pub(crate) fn fresh_index_head(root: &Path) -> Option<String> {
    let status = mcp_status(root)?;
    if status["verdict"] != "FRESH" {
        return None;
    }
    status["freshnessSeal"]["headAtCapture"]
        .as_str()
        .map(str::to_owned)
}

fn parse_meta(raw: Option<&str>) -> Result<Value, Failure> {
    Ok(serde_json::from_str(
        raw.ok_or("missing snapshot metadata")?,
    )?)
}

fn verify_index_binding(
    snapshot: &IndexHealthSnapshot,
    indexed: &IndexedInputs,
) -> Result<Value, Failure> {
    let plane = parse_meta(snapshot.plane_a_index_snapshot.as_deref())?;
    let registry = parse_meta(snapshot.unresolved_reference_index.as_deref())?;
    let empty_registry_hash = digest_canonical(&json!([]))?;
    if indexed.schema_version != 2
        || indexed.attestation_set_hash.is_some()
        || snapshot.attestation_index.is_some()
        || indexed.inputs.working_diff_hash.as_deref() != Some(CLEAN_WORKING_DIFF)
        || plane["schemaVersion"] != 1
        || plane["sidecarDigest"] != digest_canonical(&plane["sidecar"])?
        || plane["workspaceDigest"] != digest_canonical(&plane["workspace"])?
        || digest_canonical(&plane)? != indexed.inputs.plane_a_index_snapshot_hash
        || plane["unresolvedReferenceIndexHash"] != empty_registry_hash
        || registry["schemaVersion"] != 1
        || registry["kind"] != "plane_a_unresolved_reference_index"
        || registry["indexHash"] != empty_registry_hash
        || registry["references"] != json!([])
    {
        return Err("unsupported or unbound persisted SQL index".into());
    }
    let observed = parse_meta(snapshot.observed_hunk_index.as_deref())?;
    let repository = observed["repositoryIdentity"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or("missing observed-hunk repository identity")?;
    let observed_payload = json!({
        "schemaVersion": 1,
        "repositoryIdentity": repository,
        "workingDiffHash": CLEAN_WORKING_DIFF,
        "hunks": []
    });
    if observed["schemaVersion"] != 1
        || observed["workingDiffHash"] != CLEAN_WORKING_DIFF
        || observed["hunks"] != json!([])
        || observed["indexHash"] != indexed.observed_hunk_index_hash
        || digest_canonical(&observed_payload)? != indexed.observed_hunk_index_hash
    {
        return Err("invalid persisted observed-hunk index".into());
    }
    Ok(plane)
}

fn assess_checkpointed_index(
    root: &Path,
    repository_root: &str,
    head_commit: &str,
    analysis_input_hash: &str,
    tool_version: &str,
) -> Result<(Value, Value), Failure> {
    let semantic_model_hash = observe_empty_model(root).map_err(|error| format!("{error:?}"))?;
    let snapshot =
        read_checkpointed_index_health_snapshot(root).map_err(|error| format!("{error:?}"))?;
    let indexed: IndexedInputs = serde_json::from_str(
        snapshot
            .control_index_snapshot
            .as_deref()
            .ok_or("missing control record")?,
    )?;
    if !canonical_recorded_time(&indexed.captured_at) {
        return Err("unsupported control capture time".into());
    }
    let plane = verify_index_binding(&snapshot, &indexed)?;
    let store_schema_version = snapshot
        .schema_version
        .as_deref()
        .ok_or("missing schema version")?
        .parse()?;
    let plane_a_index_snapshot_hash = indexed.inputs.plane_a_index_snapshot_hash.clone();
    let repository_graph_hash =
        semctx_sql_index::repository_facts_hash(&decode_sql_facts(snapshot)?)?;
    let seal = assemble_seal(&SealInput {
        current: ObservedInputs {
            repository_root: repository_root.to_owned(),
            head_commit: head_commit.to_owned(),
            repository_graph_hash,
            semantic_model_hash,
            analysis_input_hash: analysis_input_hash.to_owned(),
            working_diff_hash: Some(CLEAN_WORKING_DIFF.to_owned()),
            plane_a_index_snapshot_hash,
            store_schema_version,
            tool_version: tool_version.to_owned(),
        },
        indexed,
    })
    .map_err(|error| format!("{error:?}"))?;
    Ok((seal, plane))
}

fn status_report(seal: Value) -> Result<Value, Failure> {
    let short_head = |key| -> Result<&str, Failure> {
        let head = seal[key].as_str().ok_or("expected observed head")?;
        Ok(if head.len() == 40 { &head[..12] } else { head })
    };
    let mut reasons = Vec::new();
    let mut explanation = Vec::new();
    for (current, recorded, reason, detail) in [
        (
            "repositoryRoot",
            "indexedRepositoryRoot",
            "REPOSITORY_ROOT_MISMATCH",
            format!(
                "the index was sealed for {}, this repository is {}",
                seal["indexedRepositoryRoot"]
                    .as_str()
                    .ok_or("missing indexed root")?,
                seal["repositoryRoot"]
                    .as_str()
                    .ok_or("missing current root")?
            ),
        ),
        (
            "headAtCapture",
            "indexedHeadCommit",
            "HEAD_MISMATCH",
            format!(
                "the index was sealed at {}, HEAD is now {}",
                short_head("indexedHeadCommit")?,
                short_head("headAtCapture")?
            ),
        ),
        (
            "repositoryGraphHash",
            "indexedRepositoryGraphHash",
            "REPOSITORY_GRAPH_MISMATCH",
            "the stored repository graph no longer hashes to the sealed graph".to_owned(),
        ),
        (
            "semanticModelHash",
            "indexedSemanticModelHash",
            "SEMANTIC_MODEL_MISMATCH",
            ".semctx/semantic changed since the index was sealed".to_owned(),
        ),
        (
            "analysisInputHash",
            "indexedAnalysisInputHash",
            "ANALYSIS_INPUT_MISMATCH",
            "the analyzed files or the analysis configuration changed since the index was sealed"
                .to_owned(),
        ),
        (
            "workingDiffHash",
            "indexedWorkingDiffHash",
            "WORKING_DIFF_MISMATCH",
            "the uncommitted changes differ from those present when the index was sealed"
                .to_owned(),
        ),
        (
            "storeSchemaVersion",
            "indexedStoreSchemaVersion",
            "STORE_SCHEMA_MISMATCH",
            format!(
                "the store schema is {}, the index was sealed under {}",
                seal["storeSchemaVersion"], seal["indexedStoreSchemaVersion"]
            ),
        ),
        (
            "toolVersion",
            "indexedToolVersion",
            "TOOL_VERSION_MISMATCH",
            format!(
                "the index was sealed by {}, this is {}",
                seal["indexedToolVersion"]
                    .as_str()
                    .ok_or("missing indexed tool version")?,
                seal["toolVersion"]
                    .as_str()
                    .ok_or("missing current tool version")?
            ),
        ),
    ] {
        if seal[current] != seal[recorded] {
            reasons.push(reason);
            explanation
                .push(json!({"reason":reason,"code":reason,"detail":detail,"remedy":REMEDY}));
        }
    }
    let fresh = reasons.is_empty();
    Ok(json!({
        "schemaVersion": 1, "kind": "control_freshness_status",
        "basis": "control_index_snapshot_v1", "verdict": if fresh { "FRESH" } else { "STALE" },
        "canRunHighRiskControl": fresh, "reasons": reasons, "freshnessSeal": seal,
        "explanation": explanation
    }))
}

fn optional_baseline(root: &Path) -> Result<Option<Vec<u8>>, Failure> {
    let path = root.join(".semctx/verification-state.json");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(metadata) if metadata.is_file() && metadata.len() < 4096 => Ok(Some(fs::read(path)?)),
        _ => Err("unsupported verification baseline file".into()),
    }
}

fn check_baseline(baseline: Option<&[u8]>, current: &Value) -> Result<(), Failure> {
    let Some(baseline) = baseline else {
        return Ok(());
    };
    let state: Value = serde_json::from_slice(baseline)?;
    let recognized_time = state["recordedAt"]
        .as_str()
        .is_some_and(canonical_recorded_time);
    if state["version"] != 3
        || !matches!(state["verdict"].as_str(), Some("PASS" | "WARN" | "BLOCK"))
        || !recognized_time
        || ["contentStateHash", "repositoryStateHash"]
            .into_iter()
            .any(|key| current[key].is_null() || state[key] != current[key])
        || !state["headCommit"]
            .as_str()
            .is_some_and(|value| (40..=64).contains(&value.len()) && lowercase_hex(value))
        || [
            "analyzedSourceHash",
            "workingStateHash",
            "indexStateHash",
            "headTreeHash",
        ]
        .into_iter()
        .any(|field| {
            !state[field]
                .as_str()
                .and_then(|value| value.strip_prefix("sha256:"))
                .is_some_and(|value| value.len() == 64 && lowercase_hex(value))
        })
    {
        return Err("unsupported or stale verification baseline".into());
    }
    Ok(())
}

fn canonical_recorded_time(stamp: &str) -> bool {
    let bytes = stamp.as_bytes();
    if bytes.len() != 24
        || !bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            10 => *byte == b'T',
            13 | 16 => *byte == b':',
            19 => *byte == b'.',
            23 => *byte == b'Z',
            _ => byte.is_ascii_digit(),
        })
    {
        return false;
    }
    let part = |start, end| {
        bytes[start..end]
            .iter()
            .fold(0_u8, |number, digit| number * 10 + (digit - b'0'))
    };
    let year = i32::from(part(0, 2)) * 100 + i32::from(part(2, 4));
    time::Month::try_from(part(5, 7))
        .is_ok_and(|month| time::Date::from_calendar_date(year, month, part(8, 10)).is_ok())
        && time::Time::from_hms(part(11, 13), part(14, 16), part(17, 19)).is_ok()
}

fn lowercase_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| matches!(byte,b'0'..=b'9' | b'a'..=b'f'))
}

fn assess(root: &Path, tool_version: &str) -> Result<(Value, Value), Failure> {
    let verified = semctx_verification_state_native::capture_clean_git_state(root)?;
    let observed = semctx_sql_index::capture(root)?;
    let baseline = optional_baseline(root)?;
    check_baseline(baseline.as_deref(), &verified)?;
    let root_identity = observed["config"]["repositoryRoot"]
        .as_str()
        .ok_or("missing observed repository root")?
        .replace('\\', "/");
    let git_status: Vec<u8> = serde_json::from_value(observed["gitStatus"].clone())?;
    let head_commit = observe_clean_status(&git_status).map_err(|error| format!("{error:?}"))?;
    if verified["headCommit"] != head_commit {
        return Err("independent Git observations disagree".into());
    }
    let analysis_input_hash = semctx_sql_index::analysis_input_hash(&observed)?;
    let (seal, plane) = assess_checkpointed_index(
        root,
        &root_identity,
        head_commit,
        &analysis_input_hash,
        tool_version,
    )?;
    let captured_at = plane["capturedAt"]
        .as_str()
        .filter(|value| canonical_recorded_time(value))
        .ok_or("unsupported index capture time")?;
    let expected = semctx_sql_index::prepare_index(root, &observed, captured_at, tool_version)?;
    let expected_plane = parse_meta(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .map(String::as_str),
    )?;
    if plane != expected_plane {
        return Err("unsupported Plane A capture".into());
    }
    if semctx_verification_state_native::capture_clean_git_state(root)? != verified
        || semctx_sql_index::capture(root)? != observed
        || optional_baseline(root)? != baseline
        || observe_empty_model(root).is_err()
    {
        return Err("repository inputs changed during freshness capture".into());
    }
    Ok((status_report(seal)?, plane))
}

fn index_health(status: &Value, plane: &Value) -> Result<Value, Failure> {
    let fresh = status["verdict"] == "FRESH";
    if !fresh && status["reasons"] != json!(["HEAD_MISMATCH"]) {
        return Err("unsupported SQL freshness state".into());
    }
    let sidecar = &plane["sidecar"];
    let ledger = sidecar["discoveryLedger"]
        .as_array()
        .ok_or("missing discovery ledger")?;
    let batches = sidecar["factBatches"]
        .as_array()
        .ok_or("missing fact batches")?;
    let profiles = sidecar["capabilityProfiles"]
        .as_array()
        .ok_or("missing capability profiles")?;
    let mut candidates = Vec::with_capacity(ledger.len());
    let mut decisions = Vec::new();
    let mut selected_count = 0;
    for entry in ledger {
        let scope = &entry["scope"];
        let path = scope["selectedPaths"][0]
            .as_str()
            .ok_or("missing candidate path")?;
        candidates.push(json!({
            "candidateIdentity": entry["candidateIdentity"], "path": path,
            "language": scope["language"], "workspaceUnitId": null,
            "selectionDecision": entry["selectionDecision"], "analysisOutcome": entry["analysisOutcome"],
            "selectionReasons": entry["selectionReasons"], "analysisReasons": entry["analysisReasons"],
            "producer": entry["selectedProducer"], "negativeEvidenceEligible": false,
        }));
        if entry["selectionDecision"] != "selected" {
            continue;
        }
        selected_count += 1;
        let batch = batches
            .iter()
            .find(|batch| batch["scope"] == *scope)
            .ok_or("missing selected SQL fact batch")?;
        for fact_kind in batch["factKinds"].as_array().ok_or("missing fact kinds")? {
            let negative_incomplete = "NEGATIVE_COMPLETENESS_MISSING";
            let mut reasons = vec![json!({"code": negative_incomplete, "details": [{
                "coordinate": "negativeEvidenceEligible", "expected": true, "actual": false,
            }]})];
            if !fresh {
                reasons.insert(
                    0,
                    json!({"code": "CURRENT_STATE_STALE", "details": [{
                        "coordinate": "currentFreshness", "expected": "FRESH", "actual": "STALE",
                    }]}),
                );
            }
            let sort_key =
                canonical_json(&json!([fact_kind, path, entry["candidateIdentity"], scope]))?;
            decisions.push((sort_key, json!({
                "task": "verify", "operation": "change", "factKind": fact_kind,
                "requestedScopeDescriptor": path, "candidateIdentity": entry["candidateIdentity"],
                "decisionKind": "exact_subject", "scope": scope, "outcome": "INSUFFICIENT_ANALYSIS",
                "admissible": false, "normalizedAnalysisOutcome": "analyzed",
                "reasons": reasons,
                "primaryReason": reasons[0]["code"],
                "gates": {
                    "discoveryAndScope": "passed", "bindingAndIntegrity": "passed",
                    "currentFreshness": if fresh { "passed" } else { "failed" }, "capabilityMatch": "passed",
                    "negativeCompleteness": "failed", "taskRelativeAuthority": "passed",
                },
            })));
        }
    }
    decisions.sort_by(|left, right| left.0.encode_utf16().cmp(right.0.encode_utf16()));
    let decisions: Vec<_> = decisions
        .into_iter()
        .map(|(_, decision)| decision)
        .collect();
    let mut evaluations = json!({"schemaVersion": 1, "decisions": decisions, "reasonSummary": []});
    let reasons = if fresh {
        json!(["NEGATIVE_COMPLETENESS_MISSING"])
    } else {
        json!(["CURRENT_STATE_STALE", "NEGATIVE_COMPLETENESS_MISSING"])
    };
    evaluations["reasonSummary"] = reasons.clone();
    evaluations["primaryReason"] = reasons[0].clone();
    let capabilities: Vec<_> = profiles.iter().map(|profile| json!({
        "profileId": profile["profileId"], "factKind": profile["factKind"],
        "language": profile["scope"]["language"], "producer": profile["producer"],
        "completenessClaim": profile["completenessClaim"],
        "negativeEvidenceEligible": profile["negativeEvidenceEligible"], "label": profile["label"],
    })).collect();
    Ok(json!({
        "schemaVersion": 1, "kind": "index_health", "capturedAt": plane["capturedAt"],
        "binding": {"status": "valid", "sidecarDigest": plane["sidecarDigest"], "workspaceDigest": plane["workspaceDigest"]},
        "freshness": {"verdict": status["verdict"], "canRunHighRiskControl": status["canRunHighRiskControl"], "reasons": status["reasons"]},
        "coverage": {
            "status": if fresh { "partial" } else { "insufficient" },
            "candidates": candidates.len(), "selected": selected_count, "excluded": candidates.len() - selected_count,
            "analyzed": selected_count, "disabled": 0, "unsupported": 0, "failed": 0,
        },
        "candidates": candidates, "capabilities": capabilities, "workspace": plane["workspace"],
        "evaluations": evaluations, "reasonSummary": reasons,
    }))
}
