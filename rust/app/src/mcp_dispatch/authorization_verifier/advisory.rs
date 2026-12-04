use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const REPORT_DOMAIN: &[u8] = b"SEMCTX_CHANGE_AUTHORIZATION_VERIFICATION_REPORT_V1\0";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum IntegrityReason {
    CapsuleSchemaInvalid,
    SubjectRederivationMismatch,
    PolicyEvaluationRederivationMismatch,
    VerdictRederivationMismatch,
    ReasonCodesRederivationMismatch,
    EvidenceUniverseRederivationMismatch,
    AuthorityDescriptorRederivationMismatch,
}

impl IntegrityReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::CapsuleSchemaInvalid => "CAPSULE_SCHEMA_INVALID",
            Self::SubjectRederivationMismatch => "SUBJECT_REDERIVATION_MISMATCH",
            Self::PolicyEvaluationRederivationMismatch => "POLICY_EVALUATION_REDERIVATION_MISMATCH",
            Self::VerdictRederivationMismatch => "VERDICT_REDERIVATION_MISMATCH",
            Self::ReasonCodesRederivationMismatch => "REASON_CODES_REDERIVATION_MISMATCH",
            Self::EvidenceUniverseRederivationMismatch => "EVIDENCE_UNIVERSE_REDERIVATION_MISMATCH",
            Self::AuthorityDescriptorRederivationMismatch => {
                "AUTHORITY_DESCRIPTOR_REDERIVATION_MISMATCH"
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum Verdict {
    Allow,
    Deny,
    RequireEvidence,
}

impl Verdict {
    fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "ALLOW",
            Self::Deny => "DENY",
            Self::RequireEvidence => "REQUIRE_EVIDENCE",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Authority {
    Matched,
    Mismatched,
    Unknown,
}

impl Authority {
    fn as_str(self) -> &'static str {
        match self {
            Self::Matched => "MATCHED",
            Self::Mismatched => "MISMATCHED",
            Self::Unknown => "UNKNOWN",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SealedDerivations {
    digest: String,
    recorded_verdict: Verdict,
    recorded_evaluated_at: String,
    recorded_reasons: Vec<String>,
    current_verdict: Verdict,
    current_reasons: Vec<String>,
    subject_change_id: String,
    subject_hash: String,
    capsule_hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AdvisoryInputs {
    expected_digest: Option<String>,
    verified_at: String,
    integrity_reasons: Vec<IntegrityReason>,
    sealed: Option<SealedDerivations>,
}

fn authority(expected: Option<&str>, recorded: Option<&str>) -> (Authority, Vec<&'static str>) {
    match (expected, recorded) {
        (None, _) => (Authority::Unknown, vec!["EXPECTED_AUTHORITY_DIGEST_ABSENT"]),
        (Some(_), None) => (Authority::Unknown, Vec::new()),
        (Some(expected), Some(recorded)) if expected != recorded => (
            Authority::Mismatched,
            vec!["EXPECTED_AUTHORITY_DIGEST_MISMATCH"],
        ),
        (Some(_), Some(_)) => (Authority::Matched, Vec::new()),
    }
}

fn semantic_reasons(recorded: Option<Verdict>, current: Option<Verdict>) -> Vec<&'static str> {
    [
        match recorded {
            Some(Verdict::Deny) => Some("RECORDED_DECISION_DENY"),
            Some(Verdict::RequireEvidence) => Some("RECORDED_DECISION_REQUIRE_EVIDENCE"),
            _ => None,
        },
        match current {
            Some(Verdict::Deny) => Some("CURRENT_DECISION_DENY"),
            Some(Verdict::RequireEvidence) => Some("CURRENT_DECISION_REQUIRE_EVIDENCE"),
            _ => None,
        },
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn result(
    valid: bool,
    authority: Authority,
    recorded: Option<Verdict>,
    current: Option<Verdict>,
) -> &'static str {
    if !valid
        || authority == Authority::Mismatched
        || recorded.is_none()
        || current.is_none()
        || recorded == Some(Verdict::Deny)
        || current == Some(Verdict::Deny)
    {
        "FAILED"
    } else if authority == Authority::Unknown
        || recorded == Some(Verdict::RequireEvidence)
        || current == Some(Verdict::RequireEvidence)
    {
        "REQUIRE_EVIDENCE"
    } else {
        "PASSED"
    }
}

pub(crate) fn render_advisory(mut input: AdvisoryInputs) -> Result<Value, serde_json::Error> {
    let sealed = input.sealed.as_ref();
    input.integrity_reasons.sort_unstable();
    input.integrity_reasons.dedup();
    let integrity_reasons: Vec<_> = input
        .integrity_reasons
        .into_iter()
        .map(IntegrityReason::as_str)
        .collect();
    let valid = integrity_reasons.is_empty();
    let digest = sealed.map(|value| value.digest.as_str());
    let (authority, authority_reasons) = authority(input.expected_digest.as_deref(), digest);
    let recorded = sealed.map(|value| value.recorded_verdict);
    let current = sealed.map(|value| value.current_verdict);
    let semantic_reasons = semantic_reasons(recorded, current);
    let mut reason_codes = Vec::new();
    reason_codes.extend_from_slice(&integrity_reasons);
    reason_codes.extend_from_slice(&authority_reasons);
    reason_codes.extend_from_slice(&semantic_reasons);
    if reason_codes.is_empty() {
        reason_codes.push("VERIFICATION_PASSED");
    }
    let mut payload = json!({
        "schemaVersion": 1,
        "kind": "change_authorization_verification_report",
        "verifierId": "semctx-change-authorization-verifier",
        "verifierVersion": "1.0.0",
        "executionAuthority": "none",
        "enforcementMode": "shadow",
        "blockingEnabled": false,
        "authorizationEffect": "advisory_verification",
        "result": result(valid, authority, recorded, current),
        "reasonCodes": reason_codes,
        "integrity": {
            "schemaVersion": 1,
            "result": if valid { "VALID" } else { "INVALID" },
            "reasons": integrity_reasons,
        },
        "authority": {
            "schemaVersion": 1,
            "expectedAuthorityDescriptorDigest": input.expected_digest,
            "recordedAuthorityDescriptorDigest": digest,
            "result": authority.as_str(),
            "reasons": authority_reasons,
        },
        "semantic": {
            "schemaVersion": 1,
            "recordedVerdict": recorded.map(Verdict::as_str),
            "recordedEvaluatedAt": sealed.map(|value| value.recorded_evaluated_at.as_str()),
            "recordedReasonCodes": sealed.map(|value| value.recorded_reasons.as_slice()).unwrap_or_default(),
            "currentVerdict": current.map(Verdict::as_str),
            "currentEvaluatedAt": input.verified_at,
            "currentReasonCodes": sealed.map(|value| value.current_reasons.as_slice()).unwrap_or_default(),
            "reasons": semantic_reasons,
        },
        "subjectChangeId": sealed.map(|value| value.subject_change_id.as_str()),
        "subjectHash": sealed.map(|value| value.subject_hash.as_str()),
        "capsuleHash": sealed.map(|value| value.capsule_hash.as_str()),
        "verifiedAt": input.verified_at,
    });
    let preimage = serde_json_canonicalizer::to_vec(&payload)?;
    let mut digest = Sha256::new();
    digest.update(REPORT_DOMAIN);
    digest.update(&preimage);
    payload["reportHash"] = json!(format!("sha256:{:x}", digest.finalize()));
    Ok(payload)
}
