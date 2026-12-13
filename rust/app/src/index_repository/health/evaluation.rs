use super::{Failure, array, policy};
use semctx_canonical::canonical_json;
use serde_json::{Value, json};

pub(super) const REASONS: &[&str] = &[
    "AMBIGUOUS_LAYOUT",
    "AMBIGUOUS_SCOPE",
    "DISCOVERY_NOT_ESTABLISHED",
    "ANALYSIS_DISABLED",
    "LANGUAGE_UNSUPPORTED",
    "PRODUCER_FAILED",
    "BINDING_UNSEALED",
    "BINDING_INVALID",
    "CURRENT_STATE_UNSEALED",
    "CURRENT_STATE_STALE",
    "SCOPE_MISMATCH",
    "CAPABILITY_MISSING",
    "PRODUCER_VERSION_MISMATCH",
    "CONFIG_DIGEST_MISMATCH",
    "SCHEMA_DIGEST_MISMATCH",
    "EVIDENCE_CONTRACT_MISMATCH",
    "NEGATIVE_COMPLETENESS_MISSING",
    "POLICY_DENIED",
];

pub(super) fn ordered(codes: &[Value]) -> Vec<Value> {
    REASONS
        .iter()
        .filter(|code| codes.iter().any(|value| value == *code))
        .map(|code| json!(code))
        .collect()
}

pub(super) fn terminal(outcome: &Value) -> Option<&'static str> {
    match outcome.as_str() {
        Some("disabled") => Some("ANALYSIS_DISABLED"),
        Some("unsupported") => Some("LANGUAGE_UNSUPPORTED"),
        Some("failed") => Some("PRODUCER_FAILED"),
        _ => None,
    }
}

fn detail(coordinate: &str, expected: Value, actual: Value) -> Value {
    json!({"coordinate":coordinate, "expected":expected, "actual":actual})
}

fn mismatch(
    failures: &mut Vec<(&'static str, Value)>,
    code: &'static str,
    coordinate: &str,
    expected: &Value,
    actual: &Value,
) {
    if expected != actual {
        failures.push((code, detail(coordinate, expected.clone(), actual.clone())));
    }
}

fn normalized(failures: Vec<(&'static str, Value)>) -> Result<Vec<Value>, Failure> {
    REASONS.iter().filter_map(|code| {
        let details: Vec<_> = failures.iter().filter(|(candidate, _)| candidate == code).map(|(_, value)| value.clone()).collect();
        (!details.is_empty()).then_some((*code, details))
    }).map(|(code, details)| {
        let mut keyed = details.into_iter().map(|value| {
            Ok((format!("{}\0{}\0{}", value["coordinate"].as_str().ok_or("invalid reason coordinate")?, canonical_json(&value["expected"])?, canonical_json(&value["actual"])?), value))
        }).collect::<Result<Vec<_>, Failure>>()?;
        keyed.sort_by(|left, right| left.0.encode_utf16().cmp(right.0.encode_utf16()));
        keyed.dedup_by(|left, right| left.0 == right.0);
        Ok(json!({"code":code, "details":keyed.into_iter().map(|(_, detail)| detail).collect::<Vec<_>>()}))
    }).collect()
}

fn decision(entry: &Value, path: &str, kind: &str) -> Value {
    json!({
        "task":"verify", "operation":"change", "factKind":kind,
        "requestedScopeDescriptor":path, "candidateIdentity":entry["candidateIdentity"],
        "decisionKind":"exact_subject", "scope":entry["scope"],
        "normalizedAnalysisOutcome":entry["analysisOutcome"],
        "gates":{"discoveryAndScope":"failed", "bindingAndIntegrity":"not_applicable",
            "currentFreshness":"not_applicable", "capabilityMatch":"not_applicable",
            "negativeCompleteness":"not_applicable", "taskRelativeAuthority":"not_applicable"},
    })
}

fn finish(mut decision: Value, failures: Vec<(&'static str, Value)>) -> Result<Value, Failure> {
    let reasons = normalized(failures)?;
    let insufficient = reasons
        .iter()
        .any(|reason| reason["code"] != "POLICY_DENIED");
    decision["outcome"] = json!(if reasons.is_empty() {
        "PASS"
    } else if insufficient {
        "INSUFFICIENT_ANALYSIS"
    } else {
        "POLICY_DENIED"
    });
    decision["admissible"] = json!(reasons.is_empty());
    if let Some(first) = reasons.first() {
        decision["primaryReason"] = first["code"].clone();
    }
    decision["reasons"] = json!(reasons);
    Ok(decision)
}

fn capability_failures(
    profile: Option<&Value>,
    batch: &Value,
    requirement: Option<&Value>,
    count: usize,
) -> Vec<(&'static str, Value)> {
    let Some(requirement) = requirement else {
        return vec![(
            "CAPABILITY_MISSING",
            detail("capabilityRequirementCardinality", json!(1), json!(0)),
        )];
    };
    let Some(profile) = profile else {
        return vec![(
            "CAPABILITY_MISSING",
            detail("capabilityProfileCardinality", json!(1), json!(count)),
        )];
    };
    let mut failures = Vec::new();
    for coordinate in [
        "repositoryIdentity",
        "sourceStateDigest",
        "selectedPathSetDigest",
        "selectedPaths",
        "workspaceUnitId",
    ] {
        mismatch(
            &mut failures,
            "SCOPE_MISMATCH",
            coordinate,
            &profile["scope"][coordinate],
            &batch["scope"][coordinate],
        );
    }
    for (code, coordinate, expected, actual) in [
        (
            "CAPABILITY_MISSING",
            "language",
            &profile["scope"]["language"],
            &batch["scope"]["language"],
        ),
        (
            "CAPABILITY_MISSING",
            "dialectVersion",
            &profile["scope"]["dialectVersion"],
            &batch["scope"]["dialectVersion"],
        ),
        (
            "CAPABILITY_MISSING",
            "producerIdentity",
            &profile["producer"]["identity"],
            &batch["producer"]["identity"],
        ),
        (
            "PRODUCER_VERSION_MISMATCH",
            "producerVersion",
            &profile["producer"]["version"],
            &batch["producer"]["version"],
        ),
        (
            "CONFIG_DIGEST_MISMATCH",
            "producerConfigurationDigest",
            &profile["producerConfigurationDigest"],
            &batch["producerConfigurationDigest"],
        ),
        (
            "SCHEMA_DIGEST_MISMATCH",
            "factSchemaDigest",
            &profile["factSchemaDigest"],
            &batch["factSchemaDigest"],
        ),
        (
            "EVIDENCE_CONTRACT_MISMATCH",
            "evidenceContract",
            &profile["evidenceContract"],
            &batch["evidenceContract"],
        ),
        (
            "CAPABILITY_MISSING",
            "requiredLanguage",
            &requirement["language"],
            &profile["scope"]["language"],
        ),
        (
            "CAPABILITY_MISSING",
            "requiredDialectVersion",
            &requirement["dialectVersion"],
            &profile["scope"]["dialectVersion"],
        ),
        (
            "CAPABILITY_MISSING",
            "requiredProducerIdentity",
            &requirement["producer"]["identity"],
            &profile["producer"]["identity"],
        ),
        (
            "PRODUCER_VERSION_MISMATCH",
            "requiredProducerVersion",
            &requirement["producer"]["version"],
            &profile["producer"]["version"],
        ),
        (
            "CONFIG_DIGEST_MISMATCH",
            "requiredProducerConfigurationDigest",
            &requirement["producerConfigurationDigest"],
            &profile["producerConfigurationDigest"],
        ),
        (
            "SCHEMA_DIGEST_MISMATCH",
            "requiredFactSchemaDigest",
            &requirement["factSchemaDigest"],
            &profile["factSchemaDigest"],
        ),
        (
            "EVIDENCE_CONTRACT_MISMATCH",
            "requiredEvidenceContract",
            &requirement["evidenceContract"],
            &profile["evidenceContract"],
        ),
        (
            "CAPABILITY_MISSING",
            "resolutionSemantics",
            &requirement["resolutionSemantics"],
            &profile["resolutionSemantics"],
        ),
        (
            "CAPABILITY_MISSING",
            "soundnessClaim",
            &requirement["soundnessClaim"],
            &profile["soundnessClaim"],
        ),
        (
            "CAPABILITY_MISSING",
            "completenessClaim",
            &requirement["completenessClaim"],
            &profile["completenessClaim"],
        ),
    ] {
        mismatch(&mut failures, code, coordinate, expected, actual);
    }
    failures
}

fn evaluate(
    entry: &Value,
    path: &str,
    kind: &str,
    plane: &Value,
    status: &Value,
    config: &Value,
    evidence: &policy::Evidence,
) -> Result<Value, Failure> {
    let mut decision = decision(entry, path, kind);
    let scope = &entry["scope"];
    let diagnostics = array(&plane["workspace"], "diagnostics")?;
    let mut roots: Vec<_> = diagnostics
        .iter()
        .flat_map(|diagnostic| diagnostic["roots"].as_array().into_iter().flatten())
        .filter(|root| {
            root.as_str().is_some_and(|root| {
                root == "." || path == root || path.starts_with(&format!("{root}/"))
            })
        })
        .cloned()
        .collect();
    super::sort_values(&mut roots)?;
    roots.dedup();
    if !roots.is_empty() {
        decision["decisionKind"] = json!("pre_subject");
        decision
            .as_object_mut()
            .ok_or("invalid decision")?
            .remove("scope");
        decision
            .as_object_mut()
            .ok_or("invalid decision")?
            .remove("normalizedAnalysisOutcome");
        return finish(
            decision,
            vec![(
                "AMBIGUOUS_LAYOUT",
                detail(
                    "workspaceRoots",
                    json!("one unambiguous workspace ancestry"),
                    json!(roots),
                ),
            )],
        );
    }
    if let Some(code) = terminal(&entry["analysisOutcome"]) {
        return finish(
            decision,
            vec![(
                code,
                detail(
                    "analysisOutcome",
                    json!("analyzed"),
                    entry["analysisOutcome"].clone(),
                ),
            )],
        );
    }
    let sidecar = &plane["sidecar"];
    let results: Vec<_> = array(sidecar, "producerResults")?
        .iter()
        .filter(|result| {
            result["status"] == "completed"
                && result["scope"] == *scope
                && result["producer"] == entry["selectedProducer"]
                && !entry["selectedProducer"].is_null()
        })
        .collect();
    let batches: Vec<_> = array(sidecar, "factBatches")?
        .iter()
        .filter(|batch| {
            batch["scope"] == *scope
                && batch["producer"] == entry["selectedProducer"]
                && !entry["selectedProducer"].is_null()
                && batch["factKinds"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|value| value == kind))
        })
        .collect();
    let count = if batches.len() == 1 {
        batches
            .iter()
            .filter(|batch| {
                results
                    .first()
                    .is_some_and(|result| batch["batchId"] == result["factBatchId"])
            })
            .count()
    } else {
        batches.len()
    };
    if results.len() != 1 || count != 1 {
        decision["normalizedAnalysisOutcome"] = json!("failed");
        let (coordinate, actual) = if results.len() != 1 {
            ("resultCardinality", results.len())
        } else {
            ("factBatchCardinality", count)
        };
        return finish(
            decision,
            vec![(
                "PRODUCER_FAILED",
                detail(coordinate, json!(1), json!(actual)),
            )],
        );
    }
    let batch = batches[0];
    let profiles: Vec<_> = array(sidecar, "capabilityProfiles")?
        .iter()
        .filter(|profile| {
            profile["factKind"] == kind
                && batch["capabilityProfileIds"]
                    .as_array()
                    .is_some_and(|ids| ids.contains(&profile["profileId"]))
        })
        .collect();
    let profile = (profiles.len() == 1).then(|| profiles[0]);
    let requirement = evidence.requirement(
        &config["version"],
        &semctx_canonical::digest_canonical(config)?,
        scope,
        kind,
        profile.map_or(&Value::Null, |profile| &profile["completenessClaim"]),
    );
    let mut failures = capability_failures(profile, batch, requirement.as_ref(), profiles.len());
    if !evidence.binding {
        failures.push((
            "BINDING_INVALID",
            detail("bindingAttestation", json!("valid"), json!("invalid")),
        ));
    }
    if let Some(code) = match status["verdict"].as_str() {
        Some("UNSEALED") => Some("CURRENT_STATE_UNSEALED"),
        Some("STALE") => Some("CURRENT_STATE_STALE"),
        _ => None,
    } {
        failures.push((
            code,
            detail(
                "currentFreshness",
                json!("FRESH"),
                status["verdict"].clone(),
            ),
        ));
    }
    if requirement.is_none()
        || profile.is_none()
        || profile.map(|profile| &profile["completenessClaim"])
            != requirement
                .as_ref()
                .map(|requirement| &requirement["completenessClaim"])
    {
        failures.push((
            "NEGATIVE_COMPLETENESS_MISSING",
            detail(
                "completenessClaim",
                requirement.as_ref().map_or_else(
                    || json!("one registered capability requirement"),
                    |requirement| requirement["completenessClaim"].clone(),
                ),
                profile.map_or(Value::Null, |profile| profile["completenessClaim"].clone()),
            ),
        ));
    }
    if profile.is_none_or(|profile| profile["negativeEvidenceEligible"] != true) {
        failures.push((
            "NEGATIVE_COMPLETENESS_MISSING",
            detail(
                "negativeEvidenceEligible",
                json!(true),
                profile.map_or(Value::Null, |profile| {
                    profile["negativeEvidenceEligible"].clone()
                }),
            ),
        ));
    }
    if !evidence.admitted(&config["version"], scope, kind)
        || kind.is_empty()
        || scope["repositoryIdentity"]
            .as_str()
            .is_none_or(str::is_empty)
        || array(scope, "selectedPaths")?.is_empty()
    {
        failures.push((
            "POLICY_DENIED",
            detail("taskRelativeAuthority", json!(true), json!(false)),
        ));
    }
    let has = |codes: &[&str]| failures.iter().any(|(code, _)| codes.contains(code));
    let gate = |codes: &[&str]| if has(codes) { "failed" } else { "passed" };
    decision["gates"] = json!({
        "discoveryAndScope":"passed", "bindingAndIntegrity":gate(&["BINDING_UNSEALED", "BINDING_INVALID"]),
        "currentFreshness":gate(&["CURRENT_STATE_UNSEALED", "CURRENT_STATE_STALE"]),
        "capabilityMatch":gate(&["SCOPE_MISMATCH", "CAPABILITY_MISSING", "PRODUCER_VERSION_MISMATCH", "CONFIG_DIGEST_MISMATCH", "SCHEMA_DIGEST_MISMATCH", "EVIDENCE_CONTRACT_MISMATCH"]),
        "negativeCompleteness":gate(&["NEGATIVE_COMPLETENESS_MISSING"]), "taskRelativeAuthority":gate(&["POLICY_DENIED"]),
    });
    finish(decision, failures)
}

pub(super) fn evaluate_all(
    plane: &Value,
    status: &Value,
    config: &Value,
    evidence: &policy::Evidence,
) -> Result<Value, Failure> {
    let mut decisions = Vec::new();
    let sidecar = &plane["sidecar"];
    for entry in array(sidecar, "discoveryLedger")?
        .iter()
        .filter(|entry| entry["selectionDecision"] == "selected")
    {
        let path = super::candidate_path(entry)?;
        let mut kinds: Vec<_> = array(sidecar, "factBatches")?
            .iter()
            .filter(|batch| {
                batch["scope"] == entry["scope"]
                    && batch["producer"] == entry["selectedProducer"]
                    && !entry["selectedProducer"].is_null()
            })
            .flat_map(|batch| batch["factKinds"].as_array().into_iter().flatten())
            .cloned()
            .collect();
        super::sort_values(&mut kinds)?;
        kinds.dedup();
        if kinds.is_empty() {
            kinds.push(json!("analysis"));
        }
        for kind in kinds {
            decisions.push(evaluate(
                entry,
                path,
                kind.as_str().ok_or("invalid fact kind")?,
                plane,
                status,
                config,
                evidence,
            )?);
        }
    }
    let mut keyed = decisions
        .into_iter()
        .map(|decision| {
            Ok((
                canonical_json(&json!([
                    "verify",
                    "change",
                    decision["factKind"],
                    decision["requestedScopeDescriptor"],
                    decision["candidateIdentity"],
                    decision["decisionKind"],
                    decision["scope"]
                ]))?,
                decision,
            ))
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    keyed.sort_by(|left, right| left.0.encode_utf16().cmp(right.0.encode_utf16()));
    let decisions: Vec<_> = keyed.into_iter().map(|(_, decision)| decision).collect();
    let codes: Vec<_> = decisions
        .iter()
        .flat_map(|decision| decision["reasons"].as_array().into_iter().flatten())
        .map(|reason| reason["code"].clone())
        .collect();
    let summary = ordered(&codes);
    let mut report = json!({"schemaVersion":1, "decisions":decisions, "reasonSummary":summary});
    if let Some(first) = summary.first() {
        report["primaryReason"] = first.clone();
    }
    Ok(report)
}
