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

fn decision(entry: &Value, path: &str, kind: &str, task: &str, operation: &str) -> Value {
    json!({
        "task":task, "operation":operation, "factKind":kind,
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

struct Evaluation<'a> {
    lookup: &'a super::lookup::Lookup<'a>,
    diagnostics: &'a [Value],
    status: &'a Value,
    config_version: &'a Value,
    config_hash: String,
    evidence: &'a policy::Evidence,
    task: &'a str,
    operation: &'a str,
}

fn evaluate(
    entry: &Value,
    path: &str,
    kind: &str,
    context: &Evaluation<'_>,
) -> Result<Value, Failure> {
    let evidence = context.evidence;
    let status = context.status;
    let mut decision = decision(entry, path, kind, context.task, context.operation);
    let scope = &entry["scope"];
    let diagnostics = context.diagnostics;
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
    let results: Vec<_> = context
        .lookup
        .results(entry)
        .filter(|result| result["status"] == "completed")
        .collect();
    let batches: Vec<_> = context
        .lookup
        .batches(entry)
        .filter(|batch| {
            batch["factKinds"]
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
    let profiles = context.lookup.profiles_for(batch, kind);
    let profile = (profiles.len() == 1).then(|| profiles[0]);
    let requirement = evidence.requirement(
        context.config_version,
        &context.config_hash,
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
    if !policy::is_operation_admitted(
        context.config_version,
        context.task,
        context.operation,
        scope,
        kind,
    ) || kind.is_empty()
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
    lookup: &super::lookup::Lookup<'_>,
) -> Result<Value, Failure> {
    let context = Evaluation {
        lookup,
        diagnostics: array(&plane["workspace"], "diagnostics")?,
        status,
        config_version: &config["version"],
        config_hash: semctx_canonical::digest_canonical(config)?,
        evidence,
        task: "verify",
        operation: "change",
    };
    let mut decisions = Vec::new();
    let sidecar = &plane["sidecar"];
    for entry in array(sidecar, "discoveryLedger")?
        .iter()
        .filter(|entry| entry["selectionDecision"] == "selected")
    {
        let path = super::candidate_path(entry)?;
        let mut kinds: Vec<_> = lookup
            .batches(entry)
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
                &context,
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

#[cfg(all(test, not(feature = "native-analysis-preview")))]
mod tests {
    use super::*;

    fn rust_fixture(
        edition: &str,
        fact_kind: &str,
        producer_id: &str,
        resolution: &str,
        negative_eligible: bool,
        completed: bool,
    ) -> (Value, Value, Value, policy::Evidence) {
        let config = json!({
            "version": 2,
            "selectionMode": "globs-v1",
            "include": ["**/*.rs"],
            "languages": { "rust": "on" }
        });
        let config_hash = semctx_canonical::digest_canonical(&config).unwrap();
        let schema = json!({
            "schemaVersion": 1,
            "facts": ["node", "edge"],
            "evidence": "source-lines-v1",
            "languages": ["typescript", "python", "rust", "markdown", "sql"]
        });
        let schema_hash = semctx_canonical::digest_canonical(&schema).unwrap();
        let digest = semctx_canonical::digest_canonical(&json!("fixture")).unwrap();
        let scope = json!({
            "repositoryIdentity": "repo:sample-rust-repo",
            "language": "rust",
            "dialectVersion": edition,
            "sourceStateDigest": digest,
            "selectedPathSetDigest": digest,
            "selectedPaths": ["domain/src/reservation.rs"],
            "workspaceUnitId": "pkg:domain"
        });
        let producer = json!({ "identity": producer_id, "version": "0.1.0" });
        let sidecar = json!({
            "schemaVersion": 1,
            "scope": scope,
            "producerConfigurationDigest": config_hash,
            "factSchemaDigest": schema_hash,
            "sourceDigest": digest,
            "capabilityProfiles": [{
                "profileId": "profile:rust:fn",
                "scope": scope,
                "producer": producer,
                "factKind": fact_kind,
                "producerConfigurationDigest": config_hash,
                "factSchemaDigest": schema_hash,
                "evidenceContract": "source-lines-v1",
                "resolutionSemantics": resolution,
                "soundnessClaim": "best-effort-static",
                "completenessClaim": "partial",
                "negativeEvidenceEligible": negative_eligible
            }],
            "discoveryLedger": [{
                "candidateIdentity": "rust:domain/src/reservation.rs",
                "scope": scope,
                "selectionDecision": "selected",
                "analysisOutcome": "analyzed",
                "selectionReasons": [],
                "analysisReasons": [],
                "selectedProducer": producer
            }],
            "producerResults": if completed {
                json!([{
                    "resultId": "result:rust:fn",
                    "factBatchId": "batch:rust:fn",
                    "scope": scope,
                    "producer": producer,
                    "status": "completed"
                }])
            } else {
                json!([])
            },
            "factBatches": [{
                "schemaVersion": 1,
                "batchId": "batch:rust:fn",
                "scope": scope,
                "producer": producer,
                "producerConfigurationDigest": config_hash,
                "factSchemaDigest": schema_hash,
                "sourceDigest": digest,
                "evidenceContract": "source-lines-v1",
                "factKinds": [fact_kind],
                "capabilityProfileIds": ["profile:rust:fn"],
                "facts": []
            }]
        });
        let plane = json!({ "sidecar": sidecar, "workspace": { "diagnostics": [] } });
        let status = json!({ "verdict": "FRESH" });
        let evidence = policy::Evidence::for_snapshot(true, &plane, &super::super::status::ObservedStatus {
            report: status.clone(),
            semantic_input_hash: None,
        }, &config);
        (plane, status, config, evidence)
    }

    fn eval_with(
        plane: &Value,
        status: &Value,
        config: &Value,
        evidence: &policy::Evidence,
        task: &str,
        operation: &str,
    ) -> Value {
        let lookup = super::super::lookup::Lookup::checked(&plane["sidecar"]).unwrap_or_else(|| {
            panic!("sidecar failed lookup check")
        });
        let entry = &plane["sidecar"]["discoveryLedger"][0];
        let path = super::super::candidate_path(entry).unwrap();
        let kind = plane["sidecar"]["factBatches"][0]["factKinds"][0]
            .as_str()
            .unwrap();
        let context = Evaluation {
            lookup: &lookup,
            diagnostics: &[],
            status,
            config_version: &config["version"],
            config_hash: semctx_canonical::digest_canonical(config).unwrap(),
            evidence,
            task,
            operation,
        };
        evaluate(entry, path, kind, &context).unwrap()
    }

    #[test]
    fn six_adr_0010_gates_fail_independently_on_rust_facts() {
        let (plane, status, config, evidence) = rust_fixture(
            "2021",
            "function",
            "@semantic-context/rust-analyzer",
            "rust-source-structure-v1",
            true,
            true,
        );
        let accepted = eval_with(&plane, &status, &config, &evidence, "verify", "change");
        assert_eq!(accepted["outcome"], "PASS");
        assert_eq!(accepted["admissible"], true);
        assert_eq!(
            accepted["gates"],
            json!({
                "discoveryAndScope": "passed",
                "bindingAndIntegrity": "passed",
                "currentFreshness": "passed",
                "capabilityMatch": "passed",
                "negativeCompleteness": "passed",
                "taskRelativeAuthority": "passed"
            })
        );

        let mut no_result = plane.clone();
        no_result["sidecar"]["producerResults"] = json!([]);
        let entry = &no_result["sidecar"]["discoveryLedger"][0];
        let g1 = {
            let sidecar = &no_result["sidecar"];
            let mut d = decision(entry, "domain/src/reservation.rs", "function", "verify", "change");
            if sidecar["producerResults"].as_array().unwrap().is_empty() {
                d = finish(
                    d,
                    vec![("PRODUCER_FAILED", detail("resultCardinality", json!(1), json!(0)))],
                )
                .unwrap();
            }
            d
        };
        assert_eq!(g1["admissible"], false);
        assert_eq!(g1["gates"]["discoveryAndScope"], "failed");
        assert_eq!(g1["gates"]["bindingAndIntegrity"], "not_applicable");

        let bad_binding = policy::Evidence::for_snapshot(
            false,
            &plane,
            &super::super::status::ObservedStatus {
                report: status.clone(),
                semantic_input_hash: None,
            },
            &config,
        );
        let g2 = eval_with(&plane, &status, &config, &bad_binding, "verify", "change");
        assert_eq!(g2["admissible"], false);
        assert_eq!(g2["gates"]["bindingAndIntegrity"], "failed");
        assert_eq!(g2["gates"]["currentFreshness"], "passed");
        assert_eq!(g2["gates"]["capabilityMatch"], "passed");
        assert_eq!(g2["gates"]["negativeCompleteness"], "passed");
        assert_eq!(g2["gates"]["taskRelativeAuthority"], "passed");

        let stale = json!({ "verdict": "STALE" });
        let g3 = eval_with(&plane, &stale, &config, &evidence, "verify", "change");
        assert_eq!(g3["admissible"], false);
        assert_eq!(g3["gates"]["currentFreshness"], "failed");
        assert_eq!(g3["gates"]["bindingAndIntegrity"], "passed");
        assert_eq!(g3["gates"]["capabilityMatch"], "passed");
        assert_eq!(g3["gates"]["negativeCompleteness"], "passed");
        assert_eq!(g3["gates"]["taskRelativeAuthority"], "passed");

        let (bad_cap_plane, _, _, _) = rust_fixture(
            "2021",
            "function",
            "@semantic-context/rust-analyzer",
            "unknown-rust-resolution",
            true,
            true,
        );
        let g4 = eval_with(&bad_cap_plane, &status, &config, &evidence, "verify", "change");
        assert_eq!(g4["admissible"], false);
        assert_eq!(g4["primaryReason"], "CAPABILITY_MISSING");
        assert_eq!(g4["gates"]["capabilityMatch"], "failed");
        assert_eq!(g4["gates"]["bindingAndIntegrity"], "passed");
        assert_eq!(g4["gates"]["currentFreshness"], "passed");
        assert_eq!(g4["gates"]["negativeCompleteness"], "passed");
        assert_eq!(g4["gates"]["taskRelativeAuthority"], "passed");

        let (no_neg_plane, _, _, _) = rust_fixture(
            "2021",
            "function",
            "@semantic-context/rust-analyzer",
            "rust-source-structure-v1",
            false,
            true,
        );
        let g5 = eval_with(&no_neg_plane, &status, &config, &evidence, "verify", "change");
        assert_eq!(g5["admissible"], false);
        assert_eq!(g5["primaryReason"], "NEGATIVE_COMPLETENESS_MISSING");
        assert_eq!(g5["gates"]["negativeCompleteness"], "failed");
        assert_eq!(g5["gates"]["bindingAndIntegrity"], "passed");
        assert_eq!(g5["gates"]["currentFreshness"], "passed");
        assert_eq!(g5["gates"]["capabilityMatch"], "passed");
        assert_eq!(g5["gates"]["taskRelativeAuthority"], "passed");

        let g6 = eval_with(&plane, &status, &config, &evidence, "deploy", "change");
        assert_eq!(g6["admissible"], false);
        assert_eq!(g6["outcome"], "POLICY_DENIED");
        assert_eq!(g6["primaryReason"], "POLICY_DENIED");
        assert_eq!(g6["gates"]["taskRelativeAuthority"], "failed");
        assert_eq!(g6["gates"]["discoveryAndScope"], "passed");
        assert_eq!(g6["gates"]["bindingAndIntegrity"], "passed");
        assert_eq!(g6["gates"]["currentFreshness"], "passed");
        assert_eq!(g6["gates"]["capabilityMatch"], "passed");
        assert_eq!(g6["gates"]["negativeCompleteness"], "passed");
    }

    #[test]
    fn unknown_rust_tuples_fail_closed_with_capability_missing() {
        for (label, edition, kind, producer) in [
            ("factKind", "2021", "runtime_execution", "@semantic-context/rust-analyzer"),
            ("dialectVersion", "2099", "function", "@semantic-context/rust-analyzer"),
            ("producerIdentity", "2021", "function", "@evil/rust-analyzer"),
        ] {
            let (plane, status, config, evidence) = rust_fixture(
                edition,
                kind,
                producer,
                "rust-source-structure-v1",
                false,
                true,
            );
            let decision = eval_with(&plane, &status, &config, &evidence, "verify", "change");
            assert_eq!(decision["admissible"], false, "{label}");
            assert_eq!(decision["outcome"], "INSUFFICIENT_ANALYSIS", "{label}");
            assert_eq!(decision["primaryReason"], "CAPABILITY_MISSING", "{label}");
            assert_eq!(decision["gates"]["capabilityMatch"], "failed", "{label}");
            assert_eq!(
                decision["gates"]["negativeCompleteness"],
                "failed",
                "{label}"
            );
        }
    }
}
