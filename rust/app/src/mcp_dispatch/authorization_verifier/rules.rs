use super::instant;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};

const EVALUATION_DOMAIN: &[u8] = b"SEMCTX_CHANGE_AUTHORIZATION_POLICY_EVALUATION_V1\0";

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Modality {
    FormallyProved,
    StaticallyVerified,
    TestObserved,
    RuntimeObserved,
    HumanApproved,
    Attested,
    Approximated,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Conclusion {
    Supports,
    Contradicts,
    Inconclusive,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ProviderStatus {
    Available,
    Degraded,
    Unavailable,
    Untrusted,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum BasisStatus {
    Realized,
    Violated,
    Unproven,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Violated,
    Insufficient,
    Satisfied,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Reason {
    PolicySatisfied,
    PolicyRuleViolated,
    ScopeExceeded,
    EvidenceContradicted,
    RequiredClaimContradicted,
    InvariantViolated,
    RequiredEvidenceMissing,
    RequiredEvidenceExpired,
    RequiredEvidenceUnbound,
    RequiredEvidenceModalityInsufficient,
    RequiredClaimUnbound,
    RequiredClaimInconclusive,
    ProviderCapabilityMissing,
    ProviderCapabilityDegraded,
    ProviderCapabilityUntrusted,
    OpenUnknown,
    SourceSealStale,
    TrustRootUnavailable,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rule {
    rule_id: String,
    required_claim_hash: String,
    scope_coordinate_ids: Option<Vec<String>>,
    allowed_modalities: Vec<Modality>,
    required_capability: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scope {
    coordinate_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Assertion {
    assertion_hash: String,
    claim_hash: String,
    conclusion: Conclusion,
    modality: Modality,
    scope: Scope,
    provider_id: String,
    observed_at: String,
    expires_at: String,
    contradicts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Provider {
    provider_id: String,
    status: ProviderStatus,
    observed_at: String,
    expires_at: String,
    trust_root_id: String,
    capabilities: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bundle {
    rule_id: String,
    assertion_hashes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ValidatedInputs {
    providers: Vec<Provider>,
    assertions: Vec<Assertion>,
    evidence_bundles: Vec<Bundle>,
    policy_rules: Vec<Rule>,
    trust_root_ids: Vec<String>,
    basis_reconciliation_terminal_status: BasisStatus,
    evaluated_at: String,
}

struct Evidence<'a> {
    providers: HashMap<&'a str, &'a Provider>,
    assertions: HashMap<&'a str, &'a Assertion>,
    bundles: HashMap<&'a str, &'a Bundle>,
    trusted_roots: HashSet<&'a str>,
    evaluated_at: &'a str,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvaluationBody<'a> {
    schema_version: u8,
    rule_id: &'a str,
    outcome: Outcome,
    reason_codes: BTreeSet<Reason>,
    contributing_assertion_hashes: Vec<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Evaluation<'a> {
    #[serde(flatten)]
    body: EvaluationBody<'a>,
    evaluation_hash: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuleDerivations<'a> {
    policy_evaluations: Vec<Evaluation<'a>>,
    verdict: &'static str,
    reason_codes: BTreeSet<Reason>,
}

pub(crate) type Failure = Box<dyn std::error::Error>;

fn checked_window(observed: &str, expires: &str, evaluated: &str) -> Result<bool, Failure> {
    let ordering = |left, right| instant::compare(left, right, 0).ok_or("invalid validated time");
    Ok(ordering(observed, evaluated)? <= 0 && ordering(evaluated, expires)? <= 0)
}

fn assertion_refusal(
    rule: &Rule,
    assertion: &Assertion,
    evidence: &Evidence<'_>,
) -> Result<Option<Reason>, Failure> {
    if assertion.claim_hash != rule.required_claim_hash {
        return Ok(Some(Reason::RequiredClaimUnbound));
    }
    if assertion.conclusion == Conclusion::Inconclusive {
        return Ok(Some(Reason::RequiredClaimInconclusive));
    }
    let Some(provider) = evidence.providers.get(assertion.provider_id.as_str()) else {
        return Ok(Some(Reason::RequiredEvidenceUnbound));
    };
    if !rule.allowed_modalities.contains(&assertion.modality) {
        return Ok(Some(Reason::RequiredEvidenceModalityInsufficient));
    }
    if !checked_window(
        &assertion.observed_at,
        &assertion.expires_at,
        evidence.evaluated_at,
    )? {
        return Ok(Some(Reason::RequiredEvidenceExpired));
    }
    let status_refusal = match provider.status {
        ProviderStatus::Untrusted => Some(Reason::ProviderCapabilityUntrusted),
        ProviderStatus::Unavailable => Some(Reason::ProviderCapabilityMissing),
        ProviderStatus::Degraded => Some(Reason::ProviderCapabilityDegraded),
        ProviderStatus::Available => None,
    };
    if status_refusal.is_some() {
        return Ok(status_refusal);
    }
    if !checked_window(
        &provider.observed_at,
        &provider.expires_at,
        evidence.evaluated_at,
    )? {
        return Ok(Some(Reason::SourceSealStale));
    }
    if !evidence
        .trusted_roots
        .contains(provider.trust_root_id.as_str())
    {
        return Ok(Some(Reason::TrustRootUnavailable));
    }
    Ok(rule
        .required_capability
        .as_ref()
        .filter(|capability| !provider.capabilities.contains(capability))
        .map(|_| Reason::ProviderCapabilityMissing))
}

fn violation(
    rule: &Rule,
    offered: &[&Assertion],
    offered_hashes: &HashSet<&str>,
) -> Option<Reason> {
    if offered.iter().any(|assertion| {
        matches!(
            assertion.modality,
            Modality::Approximated | Modality::Unknown
        )
    }) {
        return Some(Reason::PolicyRuleViolated);
    }
    if rule.scope_coordinate_ids.as_ref().is_some_and(|scope| {
        offered.iter().any(|assertion| {
            assertion
                .scope
                .coordinate_ids
                .iter()
                .any(|id| !scope.contains(id))
        })
    }) {
        return Some(Reason::ScopeExceeded);
    }
    if offered.iter().any(|assertion| {
        assertion
            .contradicts
            .iter()
            .any(|hash| offered_hashes.contains(hash.as_str()))
    }) {
        return Some(Reason::EvidenceContradicted);
    }
    offered
        .iter()
        .any(|assertion| {
            assertion.claim_hash == rule.required_claim_hash
                && assertion.conclusion == Conclusion::Contradicts
        })
        .then_some(Reason::RequiredClaimContradicted)
}

fn evaluate_rule<'a>(rule: &'a Rule, evidence: &Evidence<'a>) -> Result<Evaluation<'a>, Failure> {
    let seal =
        |outcome, reason_codes, mut hashes: Vec<&'a str>| -> Result<Evaluation<'a>, Failure> {
            hashes.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
            let body = EvaluationBody {
                schema_version: 1,
                rule_id: &rule.rule_id,
                outcome,
                reason_codes,
                contributing_assertion_hashes: hashes,
            };
            let mut preimage = body.clone();
            preimage.contributing_assertion_hashes.dedup();
            let mut digest = Sha256::new();
            digest.update(EVALUATION_DOMAIN);
            digest.update(serde_json_canonicalizer::to_vec(&preimage)?);
            Ok(Evaluation {
                body,
                evaluation_hash: format!("sha256:{:x}", digest.finalize()),
            })
        };
    let Some(bundle) = evidence.bundles.get(rule.rule_id.as_str()) else {
        return seal(
            Outcome::Insufficient,
            [Reason::RequiredEvidenceMissing].into(),
            Vec::new(),
        );
    };
    let offered = bundle
        .assertion_hashes
        .iter()
        .map(|hash| {
            evidence
                .assertions
                .get(hash.as_str())
                .copied()
                .ok_or("unbound validated assertion hash")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let offered_hashes = bundle.assertion_hashes.iter().map(String::as_str).collect();
    if let Some(reason) = violation(rule, &offered, &offered_hashes) {
        return seal(Outcome::Violated, [reason].into(), Vec::new());
    }
    let mut reasons = BTreeSet::new();
    let mut contributing = Vec::new();
    for assertion in offered {
        if let Some(reason) = assertion_refusal(rule, assertion, evidence)? {
            reasons.insert(reason);
        } else {
            contributing.push(assertion.assertion_hash.as_str());
        }
    }
    if contributing.is_empty() {
        seal(Outcome::Insufficient, reasons, contributing)
    } else {
        seal(
            Outcome::Satisfied,
            [Reason::PolicySatisfied].into(),
            contributing,
        )
    }
}

pub(crate) fn derive(input: &ValidatedInputs) -> Result<RuleDerivations<'_>, Failure> {
    let evidence = Evidence {
        providers: input
            .providers
            .iter()
            .map(|value| (value.provider_id.as_str(), value))
            .collect(),
        assertions: input
            .assertions
            .iter()
            .map(|value| (value.assertion_hash.as_str(), value))
            .collect(),
        bundles: input
            .evidence_bundles
            .iter()
            .map(|value| (value.rule_id.as_str(), value))
            .collect(),
        trusted_roots: input.trust_root_ids.iter().map(String::as_str).collect(),
        evaluated_at: &input.evaluated_at,
    };
    let mut policy_evaluations = input
        .policy_rules
        .iter()
        .map(|rule| evaluate_rule(rule, &evidence))
        .collect::<Result<Vec<_>, _>>()?;
    policy_evaluations.sort_by(|left, right| left.evaluation_hash.cmp(&right.evaluation_hash));
    let ceiling = match input.basis_reconciliation_terminal_status {
        BasisStatus::Realized => Outcome::Satisfied,
        BasisStatus::Violated => Outcome::Violated,
        BasisStatus::Unproven => Outcome::Insufficient,
    };
    let lowest_rule = policy_evaluations
        .iter()
        .map(|evaluation| evaluation.body.outcome)
        .min();
    let verdict = match lowest_rule.unwrap_or(Outcome::Satisfied).min(ceiling) {
        Outcome::Violated => "DENY",
        Outcome::Insufficient => "REQUIRE_EVIDENCE",
        Outcome::Satisfied => "ALLOW",
    };
    let mut reason_codes = policy_evaluations
        .iter()
        .filter(|evaluation| evaluation.body.outcome != Outcome::Satisfied)
        .flat_map(|evaluation| evaluation.body.reason_codes.iter().copied())
        .collect::<BTreeSet<_>>();
    if input.basis_reconciliation_terminal_status != BasisStatus::Realized {
        reason_codes.insert(Reason::OpenUnknown);
    }
    if input.basis_reconciliation_terminal_status == BasisStatus::Violated {
        reason_codes.insert(Reason::InvariantViolated);
    }
    if reason_codes.is_empty() {
        reason_codes.insert(Reason::PolicySatisfied);
    }
    Ok(RuleDerivations {
        policy_evaluations,
        verdict,
        reason_codes,
    })
}
