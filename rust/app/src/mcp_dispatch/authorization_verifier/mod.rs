mod advisory;
mod authority_graph;
mod basis;
mod bundle;
mod capsule;
mod change_set;
mod continuation;
mod descriptor;
mod envelope;
mod handoff;
mod instant;
mod primitives;
mod progress;
mod proofs;
pub(super) mod raw_ingress;
mod replay;
mod request;
mod rules;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const CAPSULE_DOMAIN: &[u8] = b"SEMCTX_CHANGE_AUTHORIZATION_CAPSULE_V1\0";
const UNIVERSE_DOMAIN: &[u8] = b"SEMCTX_CHANGE_AUTHORIZATION_EVIDENCE_UNIVERSE_V1\0";

enum Assembly {
    Report(Value),
    RequestError,
    Backdated,
}

fn canonical(value: &Value) -> Result<Vec<u8>, serde_json::Error> {
    serde_json_canonicalizer::to_vec(value)
}

fn digest(domain: &[u8], value: &Value) -> Result<String, serde_json::Error> {
    let mut digest = Sha256::new();
    digest.update(domain);
    digest.update(canonical(value)?);
    Ok(format!("sha256:{:x}", digest.finalize()))
}

fn check_seal(value: &Value, key: &str, domain: &[u8]) -> Option<bool> {
    let mut preimage = value.as_object()?.clone();
    let recorded = preimage.remove(key)?;
    Some(recorded.as_str()? == digest(domain, &Value::Object(preimage)).ok()?)
}

fn linked_evidence(capsule: &Value) -> Option<Value> {
    let handoff = &capsule["basis"]["record"]["capsule"];
    let change = &capsule["subject"]["changeId"];
    let claims = capsule["claims"].as_array()?;
    let assertions = capsule["assertions"].as_array()?;
    let bundles = capsule["evidenceBundles"].as_array()?;
    let providers = capsule["providers"].as_array()?;
    let rules = capsule["policyRules"].as_array()?;
    let touched = handoff["touchedCoordinateIds"].as_array()?;
    let evaluations = capsule["policyEvaluations"].as_array()?;
    if claims
        .iter()
        .any(|claim| &claim["subject"]["changeId"] != change)
    {
        return None;
    }
    for assertion in assertions {
        let claim = claims
            .iter()
            .find(|claim| claim["claimHash"] == assertion["claimHash"])?;
        let required = match assertion["modality"].as_str()? {
            "HUMAN_APPROVED" => "HUMAN_APPROVAL",
            "ATTESTED" => "ASSERTION_AUTHENTICITY",
            _ => "CHANGE_REQUIREMENT",
        };
        if assertion["sourceCommit"] != handoff["observedCommit"]
            || assertion["sourceDiffHash"] != handoff["observedWorkingDiffHash"]
            || assertion["scope"]["coordinateIds"]
                .as_array()?
                .iter()
                .any(|id| !touched.contains(id))
            || claim["subject"]["kind"] != required
            || !providers
                .iter()
                .any(|provider| provider["providerId"] == assertion["providerId"])
        {
            return None;
        }
    }
    for rule in rules {
        if !claims
            .iter()
            .any(|claim| claim["claimHash"] == rule["requiredClaimHash"])
            || evaluations
                .iter()
                .filter(|evaluation| evaluation["ruleId"] == rule["ruleId"])
                .count()
                != 1
        {
            return None;
        }
    }
    for bundle in bundles {
        if !rules.iter().any(|rule| rule["ruleId"] == bundle["ruleId"])
            || bundle["assertionHashes"].as_array()?.iter().any(|hash| {
                !assertions
                    .iter()
                    .any(|assertion| &assertion["assertionHash"] == hash)
            })
        {
            return None;
        }
    }
    let ordered_hashes = |items: &[Value], key: &str| {
        let mut hashes = items
            .iter()
            .map(|value| value[key].clone())
            .collect::<Vec<_>>();
        hashes.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
        hashes.dedup();
        hashes
    };
    let mut universe = json!({
        "schemaVersion": 1,
        "assertionHashes": ordered_hashes(assertions, "assertionHash"),
        "bundleHashes": ordered_hashes(bundles, "bundleHash"),
    });
    let hash = digest(UNIVERSE_DOMAIN, &universe).ok()?;
    universe["universeHash"] = json!(hash);
    Some(universe)
}

fn replay_graph(capsule: &Value, request: &request::Request<'_>) -> Result<Value, rules::Failure> {
    replay::independently_replay(&json!({
        "providers": capsule["providers"], "claims": capsule["claims"],
        "assertions": capsule["assertions"], "evidenceBundles": capsule["evidenceBundles"],
        "policyRules": capsule["policyRules"], "trustRootIds": capsule["authorityDescriptor"]["trustRootIds"],
        "policyDescriptor": capsule["authorityDescriptor"]["policy"],
        "trustPolicyDescriptor": capsule["authorityDescriptor"]["trustPolicy"],
        "basisReconciliationTerminalStatus": capsule["basis"]["record"]["capsule"]["reconciliationTerminalStatus"],
        "historicalAt": capsule["evaluatedAt"], "verifiedAt": request.verified_at, "expectedDigest": request.authority_digest,
    }))
}

fn report(
    request: &request::Request<'_>,
    integrity_reasons: &[&str],
    sealed: Value,
) -> Result<Assembly, serde_json::Error> {
    Ok(Assembly::Report(report_for(
        request.authority_digest.as_deref(),
        &request.verified_at,
        integrity_reasons,
        sealed,
    )?))
}

fn report_for(
    expected_digest: Option<&str>,
    verified_at: &str,
    integrity_reasons: &[&str],
    sealed: Value,
) -> Result<Value, serde_json::Error> {
    let input = serde_json::from_value(json!({
        "expectedDigest": expected_digest,
        "verifiedAt": verified_at,
        "integrityReasons": integrity_reasons,
        "sealed": sealed,
    }))?;
    advisory::render_advisory(input)
}

pub(super) enum Recovery {
    Decoded(Value),
    InvalidArguments,
    InvalidCapsule {
        pin: Option<String>,
        verified_at: String,
    },
}

pub(super) fn call_recovered(arguments: Recovery) -> Value {
    tool_result(evaluate_recovered(arguments))
}

fn evaluate_recovered(arguments: Recovery) -> Result<Assembly, rules::Failure> {
    match arguments {
        Recovery::Decoded(arguments) => evaluate(&arguments),
        Recovery::InvalidArguments => Ok(Assembly::RequestError),
        Recovery::InvalidCapsule { pin, verified_at } => Ok(Assembly::Report(report_for(
            pin.as_deref(),
            &verified_at,
            &["CAPSULE_SCHEMA_INVALID"],
            Value::Null,
        )?)),
    }
}

fn authorization_shell(capsule: &Value) -> bool {
    use self::primitives::{hash, member, nonempty, one, strict};
    const FIELDS: &[&str] = &[
        "schemaVersion",
        "kind",
        "executionAuthority",
        "enforcementMode",
        "blockingEnabled",
        "authorizationEffect",
        "capsuleId",
        "basis",
        "subject",
        "providers",
        "claims",
        "assertions",
        "evidenceBundles",
        "evidenceUniverse",
        "policyRules",
        "policyEvaluations",
        "authorityDescriptor",
        "verdict",
        "reasonCodes",
        "evaluatedAt",
        "capsuleHash",
    ];
    strict(capsule, FIELDS, &[])
        && one(&capsule["schemaVersion"])
        && capsule["kind"] == "change_authorization_capsule"
        && capsule["executionAuthority"] == "none"
        && capsule["enforcementMode"] == "shadow"
        && capsule["blockingEnabled"] == false
        && capsule["authorizationEffect"] == "advisory_record"
        && nonempty(&capsule["capsuleId"])
        && hash(&capsule["capsuleHash"])
        && ["providers", "claims", "assertions", "evidenceBundles"]
            .iter()
            .all(|key| capsule[key].is_array())
        && ["policyRules", "policyEvaluations", "reasonCodes"]
            .iter()
            .all(|key| {
                capsule[key]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            })
        && member(&capsule["verdict"], &["ALLOW", "DENY", "REQUIRE_EVIDENCE"])
        && capsule["evaluatedAt"]
            .as_str()
            .and_then(instant::parse)
            .is_some()
}

fn assemble(input: &[u8]) -> Result<Assembly, rules::Failure> {
    let request = match request::parse(input) {
        Ok(request) => request,
        Err(_) => return Ok(Assembly::RequestError),
    };
    let capsule: Value = match serde_json::from_str(request.capsule.get()) {
        Ok(capsule) => capsule,
        Err(_) => return Ok(report(&request, &["CAPSULE_SCHEMA_INVALID"], Value::Null)?),
    };
    if !authorization_shell(&capsule) {
        return Ok(report(&request, &["CAPSULE_SCHEMA_INVALID"], Value::Null)?);
    }
    let record = &capsule["basis"]["record"];
    if !primitives::strict(&capsule["basis"], &["record"], &[]) || !basis::checked_record(record)? {
        return Ok(report(&request, &["CAPSULE_SCHEMA_INVALID"], Value::Null)?);
    }
    let digest = descriptor::validate(&capsule["authorityDescriptor"], &capsule["policyRules"]);
    if digest.is_none() || !authority_graph::validated(&capsule) {
        return Ok(report(&request, &["CAPSULE_SCHEMA_INVALID"], Value::Null)?);
    }
    let universe = linked_evidence(&capsule);
    let subject = handoff::subject_projection_hash(record, &capsule["subject"]);
    let valid = subject.is_some()
        && universe.as_ref().map(canonical).transpose()?
            == Some(canonical(&capsule["evidenceUniverse"])?)
        && check_seal(&capsule, "capsuleHash", CAPSULE_DOMAIN) == Some(true);
    if !valid {
        return Ok(report(&request, &["CAPSULE_SCHEMA_INVALID"], Value::Null)?);
    }
    let recorded_at = capsule["evaluatedAt"]
        .as_str()
        .ok_or("missing admitted evaluation time")?;
    if instant::compare(&request.verified_at, recorded_at, 0).ok_or("invalid admitted time")? < 0 {
        return Ok(Assembly::Backdated);
    }
    let replayed = replay_graph(&capsule, &request)?;
    let historical = &replayed["historical"];
    let current = &replayed["current"];
    let mut reasons = Vec::new();
    for (field, reason) in [
        (
            "policyEvaluations",
            "POLICY_EVALUATION_REDERIVATION_MISMATCH",
        ),
        ("verdict", "VERDICT_REDERIVATION_MISMATCH"),
        ("reasonCodes", "REASON_CODES_REDERIVATION_MISMATCH"),
    ] {
        if canonical(&historical[field])? != canonical(&capsule[field])? {
            reasons.push(reason);
        }
    }
    if replayed["universe"]["universeHash"] != capsule["evidenceUniverse"]["universeHash"] {
        reasons.push("EVIDENCE_UNIVERSE_REDERIVATION_MISMATCH");
    }
    if replayed["authority"]["descriptorDigest"]
        != capsule["authorityDescriptor"]["descriptorDigest"]
    {
        reasons.push("AUTHORITY_DESCRIPTOR_REDERIVATION_MISMATCH");
    }
    Ok(report(
        &request,
        &reasons,
        json!({
            "digest":digest,
            "recordedVerdict":capsule["verdict"],
            "recordedEvaluatedAt":recorded_at,
            "recordedReasons":capsule["reasonCodes"],
            "currentVerdict": current["verdict"],
            "currentReasons":current["reasonCodes"],
            "subjectChangeId":capsule["subject"]["changeId"],
            "subjectHash":subject,
            "capsuleHash":capsule["capsuleHash"],
        }),
    )?)
}

const MCP_RESULT_MAX_BYTES: usize = 8 * 1024 * 1024;

pub(crate) fn call(arguments: &Value) -> Value {
    tool_result(evaluate(arguments))
}

fn evaluate(arguments: &Value) -> Result<Assembly, rules::Failure> {
    if !super::arguments::input_within_public_budget(arguments)
        || !primitives::strict(arguments, &["request"], &[])
    {
        return Ok(Assembly::RequestError);
    }
    assemble(&serde_json::to_vec(&arguments["request"])?)
}

fn tool_result(result: Result<Assembly, rules::Failure>) -> Value {
    match result {
        Ok(Assembly::Report(report)) => render_result(report),
        Ok(Assembly::RequestError | Assembly::Backdated) => super::response::invalid_arguments(),
        Err(_) => super::response::internal_error(),
    }
}

fn report_text(report: &Value) -> Result<String, serde_json::Error> {
    serde_json_canonicalizer::to_string(report)
}

/// The boolean describes a successful advisory replay only. It never grants
/// execution authority and a negative result still carries the complete report.
#[cfg(any(unix, windows))]
pub(crate) fn verify_offline(bytes: &[u8]) -> Result<(String, bool), &'static str> {
    const JSON: &str = "change authorization verification request file is not valid JSON";
    const SCHEMA: &str = "change authorization verification request failed its public schema";
    const INTERNAL: &str = "cannot produce a change authorization verification report";
    let input = std::str::from_utf8(bytes).map_err(|_| JSON)?;
    let raw = serde_json::from_str::<&serde_json::value::RawValue>(input).map_err(|_| JSON)?;
    let decoded = raw_ingress::decode_request(raw).ok_or(SCHEMA)?;
    let report = match evaluate_recovered(decoded).map_err(|_| INTERNAL)? {
        Assembly::Report(report) => report,
        Assembly::RequestError => return Err(SCHEMA),
        Assembly::Backdated => return Err("verifiedAt must not precede capsule.evaluatedAt"),
    };
    let passed = match report["result"].as_str() {
        Some("PASSED") => true,
        Some("FAILED" | "REQUIRE_EVIDENCE") => false,
        _ => return Err(INTERNAL),
    };
    Ok((report_text(&report).map_err(|_| INTERNAL)?, passed))
}

fn render_result(report: Value) -> Value {
    let Ok(text) = report_text(&report) else {
        return super::response::internal_error();
    };
    let result = super::response::successful_result(report, text);
    if result.to_string().len() > MCP_RESULT_MAX_BYTES {
        return super::response::response_too_large();
    }
    result
}
