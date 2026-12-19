use super::super::{Failure, coded, status};
use super::has_load_bearing_gate_failure;
use super::source::{Provenance, ResolvedSource};
use crate::index_v2_shared::CLEAN_WORKING_DIFF;
use semctx_canonical::digest_canonical;
use semctx_git_observation::git_output;
use semctx_index_snapshot::read_qualified_build_status;
use semctx_observed_diff::ParsedDiffChanges;
use semctx_verification_state_native::capture_recordable_verification_git_state;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;

const ZERO_DIGEST: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
const ANALYZER_IDENTITY_ASSET: &str = include_str!("../../../../assets/analyzer-identity.json");

pub(super) fn is_qualified(config: &Value) -> bool {
    config["version"] == 2
        && config["selectionMode"] == "qualified-static-v1"
        && config["analysisProfile"] == "public-monorepo-static-v1"
}

pub(super) fn check_git_version(root: &Path, is_staged_or_range: bool) -> Result<(), Failure> {
    if !is_staged_or_range {
        return Ok(());
    }
    let output =
        git_output(root, &["--version"], 4096).map_err(|error| coded("GIT_ERROR", error))?;
    if !output.status.success() {
        return Err(coded("GIT_ERROR", "failed to inspect Git version"));
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    let version = raw
        .split_whitespace()
        .find(|token| token.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
        .unwrap_or("");
    let mut parts = version.split('.').filter_map(|p| p.parse::<u32>().ok());
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    if (major, minor) < (2, 41) {
        return Err(coded(
            "UNSUPPORTED",
            "qualified staged/range verification requires Git >= 2.41 (--attr-source)",
        ));
    }
    Ok(())
}

pub(super) struct QualifiedContext<'a> {
    pub(super) root: &'a Path,
    pub(super) config: &'a Value,
    pub(super) resolved: &'a ResolvedSource,
    pub(super) parsed: &'a ParsedDiffChanges,
    pub(super) status_before: &'a Value,
    pub(super) health_report: &'a Value,
    pub(super) extra_breaks: &'a [String],
    pub(super) ignore_stale_baseline: bool,
}

pub(super) fn apply_qualified_admission(
    report: &mut Value,
    ctx: &QualifiedContext<'_>,
) -> Result<(), Failure> {
    let mut reasons = BTreeSet::new();
    let expected = collect_expected_paths(ctx.parsed);
    if expected.is_empty() {
        reasons.insert("EMPTY_CHANGE".to_owned());
    }
    if !qualified_build_complete(ctx.root) {
        reasons.insert("QUALIFIED_BUILD_INCOMPLETE".to_owned());
    }
    let (binding_status, binding_reasons) = evaluate_binding(ctx, &mut reasons);
    let index_freshness = freshness_projection(&ctx.health_report["freshness"]);
    let control_freshness = freshness_projection(ctx.status_before);
    collect_freshness_breaks(&index_freshness, &mut reasons);
    collect_freshness_breaks(&control_freshness, &mut reasons);

    let (repo_coverage, repo_blocking) = repository_coverage(ctx.health_report);
    reasons.extend(repo_blocking);
    let (change_coverage, analyzed_complete) =
        change_coverage(&expected, ctx.health_report, &mut reasons);

    let status_after = status::observe_with_stale_gate(ctx.root, ctx.ignore_stale_baseline)?;
    let check_changed = status_after["freshnessSeal"] != ctx.status_before["freshnessSeal"];
    if check_changed {
        reasons.insert("CHECK_INPUT_CHANGED".to_owned());
    }

    let can_admit = reasons.is_empty()
        && binding_status == "valid"
        && binding_reasons.is_empty()
        && analyzed_complete
        && !expected.is_empty()
        && !check_changed
        && ctx.resolved.provenance == Provenance::Proven
        && ctx.resolved.resolved_head_sha.is_some();

    let reasons_vec: Vec<String> = reasons.into_iter().collect();
    report["analysisAdmission"] = json!({
        "schemaVersion": 1,
        "profile": "public-monorepo-static-v1",
        "status": if can_admit { "admitted" } else { "rejected" },
        "identity": build_identity(ctx)?,
        "binding": {
            "status": binding_status,
            "reasons": binding_reasons,
        },
        "indexFreshness": index_freshness,
        "checkFreshness": {
            "status": if check_changed { "changed" } else { "current" },
            "reasons": if check_changed { json!(["CHECK_INPUT_CHANGED"]) } else { json!([]) },
        },
        "controlFreshness": control_freshness,
        "repositoryCoverage": repo_coverage,
        "changeCoverage": change_coverage,
        "reasons": &reasons_vec,
        "limitations": [
            "Bounded static ESM/TypeScript analysis; no runtime dependency completeness or pipeline guarantee.",
            "Deleted source post-images and unknown configurations require separate qualification.",
            "PASS does not observe tests, Turbo cache behavior, failure propagation, or pipeline execution."
        ],
        "proofObligations": [
            { "id": "tests-execution", "status": "not_observed", "observation": "Run required tests and retain exact candidate exit status." },
            { "id": "turbo-cache", "status": "not_observed", "observation": "Observe cache miss/hit and invalidation with representative tasks." },
            { "id": "failure-propagation", "status": "not_observed", "observation": "Inject a failing task and observe nonzero pipeline exit." },
            { "id": "pipeline-execution", "status": "not_observed", "observation": "Execute the actual required pipeline on the exact candidate." }
        ],
    });

    if !can_admit {
        super::append_finding(
            report,
            json!({
                "rule": "analysis_scope_incomplete",
                "tier": "strict",
                "severity": "block",
                "message": format!("Qualified analysis rejected: {}", reasons_vec.join(", ")),
                "nodeIds": [],
                "locations": [],
            }),
        );
    }
    Ok(())
}

fn qualified_build_complete(root: &Path) -> bool {
    read_qualified_build_status(root).ok().flatten().as_deref() == Some("complete")
}

fn evaluate_binding(
    ctx: &QualifiedContext<'_>,
    reasons: &mut BTreeSet<String>,
) -> (&'static str, Vec<String>) {
    let mut binding_reasons = collect_str_array(&ctx.health_report["binding"]["reasons"]);
    for reason in ctx.extra_breaks {
        if !binding_reasons.contains(reason) {
            binding_reasons.push(reason.clone());
        }
    }
    if ctx.resolved.range.is_some() {
        let wd_hash = ctx.status_before["freshnessSeal"]["workingDiffHash"]
            .as_str()
            .unwrap_or("");
        if wd_hash.is_empty() {
            reasons.insert("QUALIFIED_POST_IMAGE_UNBOUND".to_owned());
        } else if wd_hash != CLEAN_WORKING_DIFF {
            reasons.insert("QUALIFIED_POST_IMAGE_DIRTY_INDEX".to_owned());
        }
    }
    if ctx.resolved.provenance == Provenance::Proven
        && capture_recordable_verification_git_state(ctx.root).is_err()
    {
        reasons.insert("QUALIFIED_WORKING_TREE_UNTRACKED_INPUT_UNBOUND".to_owned());
    }
    let mut binding_status = match ctx.health_report["binding"]["status"].as_str() {
        Some("valid") => "valid",
        Some("invalid") => "invalid",
        _ => "absent",
    };
    if !binding_reasons.is_empty() {
        binding_status = "invalid";
        for reason in &binding_reasons {
            reasons.insert(reason.clone());
        }
    }
    (binding_status, binding_reasons)
}

fn collect_freshness_breaks(freshness: &Value, reasons: &mut BTreeSet<String>) {
    let verdict = freshness["verdict"].as_str().unwrap_or("UNSEALED");
    if !matches!(verdict, "FRESH" | "DIRTY_KNOWN") {
        reasons.extend(collect_str_array(&freshness["reasons"]));
        if verdict == "UNSEALED" {
            reasons.insert("INDEX_UNSEALED".to_owned());
        }
    }
}

fn build_identity(ctx: &QualifiedContext<'_>) -> Result<Value, Failure> {
    let source_commits: Vec<String> = if ctx.resolved.provenance == Provenance::Proven {
        ctx.resolved
            .resolved_head_sha
            .iter()
            .filter(|sha| matches!(sha.len(), 40 | 64))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let diff_text = String::from_utf8_lossy(&ctx.resolved.diff).into_owned();
    let diff_digest = digest_canonical(&Value::String(diff_text))
        .map_err(|error| coded("INTERNAL_ERROR", error))?;
    let config_digest =
        digest_canonical(ctx.config).map_err(|error| coded("INTERNAL_ERROR", error))?;
    let source_digest = digest_canonical(&json!({
        "head": ctx.resolved.head,
        "base": ctx.resolved.base,
        "mergeBase": ctx.resolved.merge_base,
    }))
    .map_err(|error| coded("INTERNAL_ERROR", error))?;
    let snapshot_digest = ctx.status_before["freshnessSeal"]["sealHash"]
        .as_str()
        .filter(|s| s.starts_with("sha256:") && s.len() == 71)
        .unwrap_or(ZERO_DIGEST)
        .to_owned();
    let analyzer = analyzer_identity()?;
    Ok(json!({
        "source": source_digest,
        "sourceCommits": source_commits,
        "baseCommit": ctx.resolved.merge_base,
        "diff": diff_digest,
        "config": config_digest,
        "analyzer": analyzer,
        "indexSnapshot": snapshot_digest,
    }))
}

fn analyzer_identity() -> Result<String, Failure> {
    parse_analyzer_identity_asset(ANALYZER_IDENTITY_ASSET)
}

fn parse_analyzer_identity_asset(raw: &str) -> Result<String, Failure> {
    let parsed: Value = serde_json::from_str(raw).map_err(|error| {
        coded(
            "INTERNAL_ERROR",
            format!("invalid embedded analyzer identity asset JSON: {error}"),
        )
    })?;
    if parsed.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
        return Err(coded(
            "INTERNAL_ERROR",
            "embedded analyzer identity asset must declare schemaVersion == 1",
        ));
    }
    if parsed.get("profile").and_then(Value::as_str) != Some("public-monorepo-static-v1") {
        return Err(coded(
            "INTERNAL_ERROR",
            "embedded analyzer identity asset must declare profile == public-monorepo-static-v1",
        ));
    }
    let engine = parsed
        .get("engine")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            coded(
                "INTERNAL_ERROR",
                "embedded analyzer identity asset must declare a non-empty string engine",
            )
        })?;
    let _ = engine;
    let digest = parsed
        .get("digest")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            coded(
                "INTERNAL_ERROR",
                "embedded analyzer identity asset is missing a string digest",
            )
        })?;
    if !is_valid_sha256_digest(digest) {
        return Err(coded(
            "INTERNAL_ERROR",
            "embedded analyzer identity asset digest must match sha256:<64 lowercase hex>",
        ));
    }
    if digest == ZERO_DIGEST {
        return Err(coded(
            "INTERNAL_ERROR",
            "embedded analyzer identity asset digest must not be the zero digest",
        ));
    }
    Ok(digest.to_owned())
}

fn is_valid_sha256_digest(digest: &str) -> bool {
    let Some(hex) = digest.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn collect_expected_paths(parsed: &ParsedDiffChanges) -> Vec<String> {
    let mut set = BTreeSet::new();
    for path in &parsed.scope_paths {
        set.insert(path.clone());
    }
    for file in &parsed.files {
        if let Some(old) = &file.old_path {
            set.insert(old.clone());
        }
    }
    set.into_iter().collect()
}

fn collect_str_array(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn freshness_projection(value: &Value) -> Value {
    let verdict = value["verdict"].as_str().unwrap_or("UNSEALED");
    let mut reasons = collect_str_array(&value["reasons"]);
    if verdict == "FRESH" {
        reasons.clear();
    } else if verdict == "DIRTY_KNOWN" {
        reasons = vec!["WORKING_TREE_DIRTY".to_owned()];
    }
    json!({
        "verdict": verdict,
        "reasons": reasons,
    })
}

fn repository_coverage(health: &Value) -> (Value, Vec<String>) {
    let candidates = health["candidates"].as_array();
    let decisions = health["evaluations"]["decisions"].as_array();
    let mut files = Vec::new();
    let mut all_complete = true;
    let mut any_analyzed = false;
    let mut blocking = Vec::new();

    if let Some(candidates) = candidates {
        for candidate in candidates {
            let Some(path) = candidate["path"].as_str() else {
                continue;
            };
            let (status, reasons) = classify_candidate(candidate, decisions);
            if status == "analyzed" {
                any_analyzed = true;
            } else if status != "excluded" {
                all_complete = false;
                blocking.push(format!("COVERAGE_{}", status.to_ascii_uppercase()));
            }
            files.push(json!({
                "path": path,
                "status": status,
                "reasons": reasons,
            }));
        }
    }
    let overall = if files.is_empty() || !any_analyzed {
        "insufficient"
    } else if all_complete {
        "complete"
    } else {
        "partial"
    };
    (json!({ "status": overall, "files": files }), blocking)
}

fn change_coverage(
    expected: &[String],
    health: &Value,
    reasons: &mut BTreeSet<String>,
) -> (Value, bool) {
    let candidates = health["candidates"].as_array();
    let decisions = health["evaluations"]["decisions"].as_array();
    let mut analyzed = Vec::new();
    let mut files = Vec::new();
    let mut complete = true;

    for path in expected {
        let candidate = candidates.and_then(|list| list.iter().find(|c| c["path"] == *path));
        let (status, file_reasons) = match candidate {
            Some(c) => classify_candidate(c, decisions),
            None => ("missing", vec!["CANDIDATE_NOT_INDEXED".to_owned()]),
        };
        if status == "analyzed" && file_reasons.is_empty() {
            analyzed.push(path.clone());
        } else {
            complete = false;
            reasons.insert(format!("CHANGE_PATH_{}", status.to_ascii_uppercase()));
        }
        files.push(json!({
            "path": path,
            "status": status,
            "reasons": file_reasons,
        }));
    }
    (
        json!({
            "expected": expected,
            "analyzed": analyzed,
            "files": files,
        }),
        complete,
    )
}

fn classify_candidate(
    candidate: &Value,
    decisions: Option<&Vec<Value>>,
) -> (&'static str, Vec<String>) {
    if candidate["selectionDecision"] == "excluded" {
        return ("excluded", Vec::new());
    }
    let outcome = candidate["analysisOutcome"].as_str().unwrap_or("missing");
    let status = match outcome {
        "analyzed" => "analyzed",
        "excluded" => "excluded",
        "unsupported" => "unsupported",
        "failed" => "failed",
        _ => "missing",
    };
    let mut reasons = BTreeSet::new();
    match (candidate["candidateIdentity"].as_str(), decisions) {
        (Some(identity), Some(decisions)) => {
            collect_load_bearing_failures(identity, decisions, &mut reasons);
        }
        _ if status == "analyzed" => {
            reasons.insert("MISSING_EVALUATIONS".to_owned());
        }
        _ => {}
    }
    let reasons: Vec<String> = reasons.into_iter().collect();
    if status == "analyzed" && !reasons.is_empty() {
        return ("failed", reasons);
    }
    (status, reasons)
}

fn collect_load_bearing_failures(
    identity: &str,
    decisions: &[Value],
    reasons: &mut BTreeSet<String>,
) {
    let matching: Vec<&Value> = decisions
        .iter()
        .filter(|d| d["candidateIdentity"] == identity)
        .collect();
    if matching.is_empty() {
        reasons.insert("MISSING_EVALUATIONS".to_owned());
        return;
    }
    if !matching.iter().any(|d| has_load_bearing_gate_failure(d)) {
        return;
    }
    for d in matching {
        if d["decisionKind"] == "pre_subject" {
            reasons.insert("PRE_SUBJECT_EVALUATION".to_owned());
        }
        let Some(gates) = d["gates"].as_object() else {
            continue;
        };
        for gate in [
            "discoveryAndScope",
            "bindingAndIntegrity",
            "currentFreshness",
            "capabilityMatch",
            "taskRelativeAuthority",
        ] {
            if gates.get(gate).and_then(Value::as_str) == Some("failed") {
                reasons.insert(format!("GATE_FAILED_{gate}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::error_code;
    use super::*;

    #[test]
    fn embedded_analyzer_identity_is_valid_and_nonzero() {
        let digest = analyzer_identity().expect("embedded analyzer identity asset must parse");
        assert!(
            is_valid_sha256_digest(&digest),
            "unexpected digest: {digest}"
        );
        assert_ne!(digest, ZERO_DIGEST);
    }

    #[test]
    fn parse_analyzer_identity_rejects_invalid_json() {
        let err = parse_analyzer_identity_asset("{not valid json").unwrap_err();
        assert_eq!(error_code(&err), "INTERNAL_ERROR");
    }

    #[test]
    fn parse_analyzer_identity_rejects_wrong_schema_version() {
        let valid_digest =
            "sha256:1111111111111111111111111111111111111111111111111111111111111111";
        for raw in [
            format!(
                r#"{{"schemaVersion":2,"profile":"public-monorepo-static-v1","engine":"legacy-ts-companion","digest":"{valid_digest}"}}"#
            ),
            format!(
                r#"{{"schemaVersion":"1","profile":"public-monorepo-static-v1","engine":"legacy-ts-companion","digest":"{valid_digest}"}}"#
            ),
            format!(
                r#"{{"profile":"public-monorepo-static-v1","engine":"legacy-ts-companion","digest":"{valid_digest}"}}"#
            ),
        ] {
            let err = parse_analyzer_identity_asset(&raw).unwrap_err();
            assert_eq!(error_code(&err), "INTERNAL_ERROR", "payload: {raw}");
        }
    }

    #[test]
    fn parse_analyzer_identity_rejects_invalid_profile_or_engine() {
        let valid_digest =
            "sha256:1111111111111111111111111111111111111111111111111111111111111111";
        for raw in [
            format!(
                r#"{{"schemaVersion":1,"profile":"other-profile","engine":"legacy-ts-companion","digest":"{valid_digest}"}}"#
            ),
            format!(
                r#"{{"schemaVersion":1,"engine":"legacy-ts-companion","digest":"{valid_digest}"}}"#
            ),
            format!(
                r#"{{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":"","digest":"{valid_digest}"}}"#
            ),
            format!(
                r#"{{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":"   ","digest":"{valid_digest}"}}"#
            ),
            format!(
                r#"{{"schemaVersion":1,"profile":"public-monorepo-static-v1","digest":"{valid_digest}"}}"#
            ),
            format!(
                r#"{{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":42,"digest":"{valid_digest}"}}"#
            ),
        ] {
            let err = parse_analyzer_identity_asset(&raw).unwrap_err();
            assert_eq!(error_code(&err), "INTERNAL_ERROR", "payload: {raw}");
        }
    }

    #[test]
    fn parse_analyzer_identity_rejects_malformed_digest() {
        let uppercase = "sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let short = "sha256:1234";
        let wrong_prefix =
            "sha512:1111111111111111111111111111111111111111111111111111111111111111";
        let non_hex = "sha256:zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
        for raw in [
            format!(
                r#"{{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":"legacy-ts-companion","digest":"{uppercase}"}}"#
            ),
            format!(
                r#"{{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":"legacy-ts-companion","digest":"{short}"}}"#
            ),
            format!(
                r#"{{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":"legacy-ts-companion","digest":"{wrong_prefix}"}}"#
            ),
            format!(
                r#"{{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":"legacy-ts-companion","digest":"{non_hex}"}}"#
            ),
            r#"{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":"legacy-ts-companion"}"#.to_owned(),
            r#"{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":"legacy-ts-companion","digest":123}"#.to_owned(),
        ] {
            let err = parse_analyzer_identity_asset(&raw).unwrap_err();
            assert_eq!(error_code(&err), "INTERNAL_ERROR", "payload: {raw}");
        }
    }

    #[test]
    fn parse_analyzer_identity_rejects_zero_digest() {
        let raw = format!(
            r#"{{"schemaVersion":1,"profile":"public-monorepo-static-v1","engine":"legacy-ts-companion","digest":"{ZERO_DIGEST}"}}"#
        );
        let err = parse_analyzer_identity_asset(&raw).unwrap_err();
        assert_eq!(error_code(&err), "INTERNAL_ERROR");
    }
}
