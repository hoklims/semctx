use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};

use super::baseline::Failure;

pub(crate) fn index_health(status: &Value, plane: &Value) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::Standard)
}

#[cfg(all(unix, feature = "rust-index-preview"))]
pub(crate) fn rust_index_health(status: &Value, plane: &Value) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::Rust)
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
pub(crate) fn ordinary_rust_index_health(status: &Value, plane: &Value) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::RecordedRust)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HealthProducer {
    Standard,
    #[cfg(any(
        all(unix, feature = "sql-python-first-record-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-markdown-read-proof"
        )
    ))]
    MixedPython,
    #[cfg(all(
        feature = "python-index-workspace-first-probe",
        any(
            unix,
            all(
                windows,
                feature = "native-only",
                feature = "python-index-windows-first-record-proof"
            )
        )
    ))]
    PythonWorkspace,
    #[cfg(all(unix, feature = "rust-index-preview"))]
    Rust,
    #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
    RecordedRust,
}

pub(crate) fn index_health_projection(
    status: &Value,
    plane: &Value,
    producer: HealthProducer,
) -> Result<Value, Failure> {
    let (legacy_typescript, rust, workspace_python) = match producer {
        HealthProducer::Standard => (false, false, false),
        #[cfg(any(
            all(unix, feature = "sql-python-first-record-preview"),
            all(
                windows,
                target_arch = "x86_64",
                feature = "windows-python-markdown-read-proof"
            )
        ))]
        HealthProducer::MixedPython => (false, false, false),
        #[cfg(all(unix, feature = "rust-index-preview"))]
        HealthProducer::Rust => (false, true, false),
        #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
        HealthProducer::RecordedRust => (false, false, false),
        #[cfg(all(
            feature = "python-index-workspace-first-probe",
            any(
                unix,
                all(
                    windows,
                    feature = "native-only",
                    feature = "python-index-windows-first-record-proof"
                )
            )
        ))]
        HealthProducer::PythonWorkspace => (false, false, true),
    };
    #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
    let recorded_rust = producer == HealthProducer::RecordedRust;
    #[cfg(not(all(unix, feature = "rust-ordinary-record-preview")))]
    let recorded_rust = false;
    let dirty_typescript = false;
    let control_runnable = status["canRunHighRiskControl"] == true;
    if legacy_typescript {
        let fresh = status["verdict"] == "FRESH" && control_runnable;
        let closed = status["verdict"] == "UNSEALED"
            && !control_runnable
            && status["freshnessSeal"].is_null()
            && status["reasons"] == json!(["SEMANTIC_LIFECYCLE_INVALID"]);
        let admitted = if dirty_typescript {
            status["verdict"] == "DIRTY_KNOWN"
                && status["reasons"] == json!(["WORKING_TREE_DIRTY"])
                && control_runnable
        } else {
            fresh || closed
        };
        if !admitted || plane["workspace"]["diagnostics"] != json!([]) {
            return Err("unsupported legacy TypeScript index-health status".into());
        }
    }
    let closed = if control_runnable {
        None
    } else if status["verdict"] == "STALE"
        && (status["reasons"] == json!(["HEAD_MISMATCH"])
            || workspace_python
                && status["reasons"] == json!(["ANALYSIS_INPUT_MISMATCH", "WORKING_DIFF_MISMATCH"]))
    {
        Some(("CURRENT_STATE_STALE", "STALE"))
    } else if status["verdict"] == "UNSEALED"
        && status["reasons"] == json!(["SEMANTIC_LIFECYCLE_INVALID"])
    {
        Some(("CURRENT_STATE_UNSEALED", "UNSEALED"))
    } else {
        return Err("unsupported SQL freshness state".into());
    };
    let sidecar = &plane["sidecar"];
    let ledger = sidecar["discoveryLedger"]
        .as_array()
        .ok_or("missing discovery ledger")?;
    if ledger
        .iter()
        .filter(|entry| entry["selectionDecision"] == "selected")
        .any(|entry| {
            let admitted = match entry["scope"]["language"].as_str() {
                Some("sql" | "markdown") => true,
                Some("typescript") => legacy_typescript,
                Some("rust") => {
                    ((rust || recorded_rust) && entry["analysisOutcome"] == "analyzed")
                        || (recorded_rust
                            && entry["analysisOutcome"] == "unsupported"
                            && entry["analysisReasons"]
                                == json!([
                                    "RUST_CRATE_MEMBERSHIP_UNPROVEN",
                                    "RUST_EDITION_UNSUPPORTED",
                                    "RUST_NAVIGATION_DISABLED",
                                ]))
                }
                Some("python") => {
                    #[cfg(any(
                        all(unix, feature = "sql-python-first-record-preview"),
                        all(
                            windows,
                            target_arch = "x86_64",
                            feature = "windows-python-markdown-read-proof"
                        )
                    ))]
                    if producer == HealthProducer::MixedPython {
                        return entry["analysisOutcome"] != "analyzed";
                    }
                    cfg!(all(any(unix, windows), feature = "python-index-preview"))
                }
                _ => false,
            };
            !admitted
        })
    {
        return Err("unsupported index-health producer scope".into());
    }
    let batches = sidecar["factBatches"]
        .as_array()
        .ok_or("missing fact batches")?;
    let profiles = sidecar["capabilityProfiles"]
        .as_array()
        .ok_or("missing capability profiles")?;
    if rust
        && (!control_runnable
            || plane["workspace"]["diagnostics"] != json!([])
            || profiles
                .iter()
                .any(|profile| profile["negativeEvidenceEligible"] != false)
            || ledger
                .iter()
                .any(|entry| match entry["selectionDecision"].as_str() {
                    Some("selected") => {
                        entry["scope"]["language"] != "rust"
                            || entry["analysisOutcome"] != "analyzed"
                    }
                    Some("excluded") => entry["analysisOutcome"] != "not_applicable",
                    _ => true,
                }))
    {
        return Err("unsupported Rust index-health coverage scope".into());
    }
    if recorded_rust
        && (!control_runnable
            || plane["workspace"]["diagnostics"] != json!([])
            || ledger.iter().any(|entry| {
                entry["selectionDecision"] == "selected"
                    && entry["scope"]["language"] != "rust"
                    && (entry["scope"]["language"] != "markdown"
                        || entry["analysisOutcome"] != "analyzed")
            }))
    {
        return Err("unsupported recorded Rust index-health scope".into());
    }
    let ordered = legacy_typescript || rust || recorded_rust;
    #[cfg(any(
        all(unix, feature = "sql-python-first-record-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-markdown-read-proof"
        )
    ))]
    let mixed_python = producer == HealthProducer::MixedPython;
    #[cfg(not(any(
        all(unix, feature = "sql-python-first-record-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-markdown-read-proof"
        )
    )))]
    let mixed_python = false;
    let report_workspace = ordered || workspace_python || mixed_python;
    let mut candidates = Vec::with_capacity(ledger.len());
    let mut decisions = Vec::new();
    let mut selected_count = 0;
    let mut unsupported_count = 0;
    let mut entries: Vec<_> = ledger.iter().collect();
    if ordered {
        entries.sort_by(|left, right| {
            let identity = |entry| ledger_identity(entry);
            identity(left)
                .encode_utf16()
                .cmp(identity(right).encode_utf16())
        });
    }
    for entry in entries {
        let scope = &entry["scope"];
        if legacy_typescript
            && (scope["selectedPaths"]
                .as_array()
                .is_none_or(|paths| paths.len() != 1)
                || (entry["selectionDecision"] != "selected"
                    && (entry["selectionDecision"] != "excluded"
                        || entry["analysisOutcome"] != "not_applicable")))
        {
            return Err("unsupported legacy TypeScript discovery candidate".into());
        }
        let path = scope["selectedPaths"][0]
            .as_str()
            .ok_or("missing candidate path")?;
        candidates.push(json!({
            "candidateIdentity": entry["candidateIdentity"], "path": path,
            "language": scope["language"],
            "workspaceUnitId": if report_workspace { &scope["workspaceUnitId"] } else { &Value::Null },
            "selectionDecision": entry["selectionDecision"], "analysisOutcome": entry["analysisOutcome"],
            "selectionReasons": entry["selectionReasons"], "analysisReasons": entry["analysisReasons"],
            "producer": entry["selectedProducer"], "negativeEvidenceEligible": false,
        }));
        if entry["selectionDecision"] != "selected" {
            continue;
        }
        selected_count += 1;
        if recorded_rust && entry["analysisOutcome"] == "unsupported" {
            unsupported_count += 1;
            let sort_key = canonical_json(&json!([
                "analysis",
                path,
                entry["candidateIdentity"],
                scope
            ]))?;
            decisions.push((sort_key, json!({
                "task": "verify", "operation": "change", "factKind": "analysis",
                "requestedScopeDescriptor": path, "candidateIdentity": entry["candidateIdentity"],
                "decisionKind": "exact_subject", "scope": scope, "outcome": "INSUFFICIENT_ANALYSIS",
                "admissible": false, "normalizedAnalysisOutcome": "unsupported",
                "reasons": [{"code": "LANGUAGE_UNSUPPORTED", "details": [{
                    "coordinate": "analysisOutcome", "expected": "analyzed", "actual": "unsupported",
                }]}],
                "primaryReason": "LANGUAGE_UNSUPPORTED",
                "gates": {
                    "discoveryAndScope": "failed", "bindingAndIntegrity": "not_applicable",
                    "currentFreshness": "not_applicable", "capabilityMatch": "not_applicable",
                    "negativeCompleteness": "not_applicable", "taskRelativeAuthority": "not_applicable",
                },
            })));
            continue;
        }
        let batch = batches
            .iter()
            .find(|batch| batch["scope"] == *scope)
            .ok_or("missing selected SQL fact batch")?;
        let kinds = batch["factKinds"].as_array().ok_or("missing fact kinds")?;
        if legacy_typescript
            && (kinds.is_empty()
                || kinds
                    .iter()
                    .enumerate()
                    .any(|(index, kind)| kinds[..index].contains(kind)))
        {
            return Err("unsupported legacy TypeScript fact kinds".into());
        }
        for fact_kind in kinds {
            if legacy_typescript {
                validate_legacy_typescript_health_kind(
                    sidecar,
                    entry,
                    batch,
                    profiles,
                    fact_kind,
                    control_runnable,
                    producer,
                )?;
            }
            let negative_incomplete = "NEGATIVE_COMPLETENESS_MISSING";
            let mut reasons = vec![json!({"code": negative_incomplete, "details": [{
                "coordinate": "negativeEvidenceEligible", "expected": true, "actual": false,
            }]})];
            if let Some((code, verdict)) = closed {
                reasons.insert(
                    0,
                    json!({"code": code, "details": [{
                        "coordinate": "currentFreshness", "expected": "FRESH", "actual": verdict,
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
                    "currentFreshness": if control_runnable { "passed" } else { "failed" }, "capabilityMatch": "passed",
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
    let reasons = if unsupported_count > 0 {
        json!(["LANGUAGE_UNSUPPORTED", "NEGATIVE_COMPLETENESS_MISSING"])
    } else if let Some((code, _)) = closed {
        json!([code, "NEGATIVE_COMPLETENESS_MISSING"])
    } else {
        json!(["NEGATIVE_COMPLETENESS_MISSING"])
    };
    evaluations["reasonSummary"] = reasons.clone();
    evaluations["primaryReason"] = reasons[0].clone();
    let mut profiles: Vec<_> = profiles.iter().collect();
    if ordered {
        profiles.sort_by(|left, right| {
            let identity = |profile| profile_identity(profile);
            identity(left)
                .encode_utf16()
                .cmp(identity(right).encode_utf16())
        });
    }
    let capabilities: Vec<_> = profiles
        .into_iter()
        .map(|profile| {
            json!({
                "profileId": profile["profileId"], "factKind": profile["factKind"],
                "language": profile["scope"]["language"], "producer": profile["producer"],
                "completenessClaim": profile["completenessClaim"],
                "negativeEvidenceEligible": profile["negativeEvidenceEligible"], "label": profile["label"],
            })
        })
        .collect();
    Ok(json!({
        "schemaVersion": 1, "kind": "index_health", "capturedAt": plane["capturedAt"],
        "binding": {"status": "valid", "sidecarDigest": plane["sidecarDigest"], "workspaceDigest": plane["workspaceDigest"]},
        "freshness": {"verdict": status["verdict"], "canRunHighRiskControl": status["canRunHighRiskControl"], "reasons": status["reasons"]},
        "coverage": {
            "status": if control_runnable && unsupported_count == 0 { "partial" } else { "insufficient" },
            "candidates": candidates.len(), "selected": selected_count, "excluded": candidates.len() - selected_count,
            "analyzed": selected_count - unsupported_count, "disabled": 0, "unsupported": unsupported_count, "failed": 0,
        },
        "candidates": candidates, "capabilities": capabilities, "workspace": plane["workspace"],
        "evaluations": evaluations, "reasonSummary": reasons,
    }))
}

fn ledger_identity(entry: &Value) -> &str {
    entry["candidateIdentity"].as_str().unwrap_or_default()
}

fn profile_identity(profile: &Value) -> &str {
    profile["profileId"].as_str().unwrap_or_default()
}

fn validate_legacy_typescript_health_kind(
    sidecar: &Value,
    entry: &Value,
    batch: &Value,
    profiles: &[Value],
    kind: &Value,
    fresh: bool,
    _producer: HealthProducer,
) -> Result<(), Failure> {
    let mixed = false;
    let scope = &entry["scope"];
    let structural_python = mixed && scope["language"] == "python";
    let identity = if structural_python {
        let manifest: Value = serde_json::from_str(include_str!(
            "../../../../packages/python-analyzer/package.json"
        ))?;
        json!({"identity":manifest["name"],"version":manifest["version"]})
    } else {
        json!({"identity":"@semantic-context/ts-analyzer","version":"0.1.0"})
    };
    let mut schema = json!({
        "schemaVersion": 1, "facts": ["node", "edge"], "evidence": "source-lines-v1",
    });
    if mixed {
        schema["languages"] = json!(["typescript", "python", "rust", "markdown", "sql"]);
    }
    let digest = digest_canonical(&schema)?;
    let structural_markdown = scope["language"] == "markdown";
    let (root_adr, structural_sql) = (false, false);
    let resolution_semantics = if structural_python {
        if !fresh
            || scope["dialectVersion"] != "<=3.12"
            || scope["workspaceUnitId"] != "workspace:."
            || batch["factKinds"] != json!(["belongs_to", "declares", "function", "module"])
        {
            return Err("unsupported first Python capability requirement".into());
        }
        "python-static-local-imports-v1"
    } else if structural_sql {
        if !fresh
            || scope.get("dialectVersion").is_some()
            || batch["factKinds"] != json!(["belongs_to", "migration"])
        {
            return Err("unsupported first SQL migration capability requirement".into());
        }
        "structural-source-v1"
    } else if structural_markdown {
        let allowed_kind = matches!(kind.as_str(), Some("belongs_to" | "document"))
            || (root_adr
                && scope["selectedPaths"] == json!(["README.md"])
                && matches!(kind.as_str(), Some("decides" | "decision")));
        if !fresh || scope.get("dialectVersion").is_some() || !allowed_kind {
            return Err("unsupported legacy Markdown capability requirement".into());
        }
        "structural-source-v1"
    } else {
        if scope["language"] != "typescript"
            || scope["dialectVersion"] != "5.9.3"
            || !matches!(
                kind.as_str(),
                Some(
                    "module"
                        | "test"
                        | "function"
                        | "class"
                        | "interface"
                        | "type"
                        | "enum"
                        | "migration"
                        | "capability"
                        | "invariant"
                        | "contract"
                        | "risk"
                        | "bounded_context"
                        | "belongs_to"
                        | "declares"
                        | "imports"
                        | "calls"
                        | "tested_by"
                        | "covers"
                        | "implements_capability"
                        | "constrained_by"
                        | "related_to"
                )
            )
        {
            return Err("unsupported legacy TypeScript capability requirement".into());
        }
        "typescript-static-v1"
    };
    if entry["selectedProducer"] != identity
        || batch["producer"] != identity
        || entry["analysisOutcome"] != "analyzed"
        || entry["analysisReasons"] != json!([])
        || batch["factSchemaDigest"] != digest
        || batch["evidenceContract"] != "source-lines-v1"
        || batch["producerConfigurationDigest"] != sidecar["producerConfigurationDigest"]
    {
        return Err("unsupported legacy TypeScript capability requirement".into());
    }
    let ids = batch["capabilityProfileIds"]
        .as_array()
        .ok_or("missing TypeScript capability profile IDs")?;
    let mut matching = profiles
        .iter()
        .filter(|profile| profile["factKind"] == *kind && ids.contains(&profile["profileId"]));
    let profile = matching
        .next()
        .ok_or("missing TypeScript capability profile")?;
    if matching.next().is_some()
        || profile["scope"] != *scope
        || profile["producer"] != identity
        || profile["producerConfigurationDigest"] != sidecar["producerConfigurationDigest"]
        || profile["factSchemaDigest"] != digest
        || profile["evidenceContract"] != "source-lines-v1"
        || profile["resolutionSemantics"] != resolution_semantics
        || ((structural_markdown || structural_sql || structural_python)
            && profile["label"] != "structural")
        || profile["soundnessClaim"] != "best-effort-static"
        || profile["completenessClaim"] != "producer-declared"
        || profile["negativeEvidenceEligible"] != false
    {
        return Err("unsupported legacy TypeScript capability profile".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_plane(language: &str) -> Value {
        let scope = json!({"language": language, "selectedPaths": ["schema.sql"]});
        json!({
            "capturedAt": "2026-01-02T03:04:05.678Z",
            "sidecarDigest": "sha256:sidecar",
            "workspaceDigest": "sha256:workspace",
            "workspace": {"diagnostics": []},
            "sidecar": {
                "discoveryLedger": [{
                    "candidateIdentity": "cand:1",
                    "scope": scope,
                    "selectionDecision": "selected",
                    "analysisOutcome": "analyzed",
                    "selectionReasons": [],
                    "analysisReasons": [],
                    "selectedProducer": {"identity": "sql", "version": "0.1.0"},
                }],
                "factBatches": [{
                    "scope": scope,
                    "factKinds": ["migration"],
                }],
                "capabilityProfiles": [{
                    "profileId": "prof:1",
                    "factKind": "migration",
                    "scope": scope,
                    "producer": {"identity": "sql", "version": "0.1.0"},
                    "completenessClaim": "producer-declared",
                    "negativeEvidenceEligible": false,
                    "label": "structural",
                }],
            },
        })
    }

    #[test]
    fn index_health_projects_fresh_stale_and_unsealed_sql() {
        let plane = sample_plane("sql");
        let fresh_status = json!({
            "verdict": "FRESH",
            "canRunHighRiskControl": true,
            "reasons": [],
        });
        let health = index_health(&fresh_status, &plane).unwrap();
        assert_eq!(health["coverage"]["status"], "partial");
        assert_eq!(health["coverage"]["selected"], 1);
        assert_eq!(
            health["reasonSummary"],
            json!(["NEGATIVE_COMPLETENESS_MISSING"])
        );

        let stale_status = json!({
            "verdict": "STALE",
            "canRunHighRiskControl": false,
            "reasons": ["HEAD_MISMATCH"],
        });
        let stale_health = index_health(&stale_status, &plane).unwrap();
        assert_eq!(stale_health["coverage"]["status"], "insufficient");
        assert_eq!(
            stale_health["reasonSummary"],
            json!(["CURRENT_STATE_STALE", "NEGATIVE_COMPLETENESS_MISSING"])
        );

        let unsealed_status = json!({
            "verdict": "UNSEALED",
            "canRunHighRiskControl": false,
            "reasons": ["SEMANTIC_LIFECYCLE_INVALID"],
        });
        let unsealed_health = index_health(&unsealed_status, &plane).unwrap();
        assert_eq!(
            unsealed_health["reasonSummary"],
            json!(["CURRENT_STATE_UNSEALED", "NEGATIVE_COMPLETENESS_MISSING"])
        );
    }

    #[test]
    fn index_health_rejects_unsupported_producer_language() {
        let plane = sample_plane("typescript");
        let fresh_status = json!({
            "verdict": "FRESH",
            "canRunHighRiskControl": true,
            "reasons": [],
        });
        assert!(index_health(&fresh_status, &plane).is_err());
    }
}
