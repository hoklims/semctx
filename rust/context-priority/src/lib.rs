#![forbid(unsafe_code)]

use context_scoring::{clamp01, reachability_score, role_match_score};
use serde::{Deserialize, Serialize};
pub mod guidance;
mod selection;
pub mod traversal;

pub use selection::{PackPrioritySelection, select_pack_priority};

use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriorityBatch {
    pub claims: Vec<RankingClaim>,
    pub nodes: Vec<RankingNode>,
    pub task_frame: RankingTask,
    pub policy: RankingPolicy,
    pub entrypoints: Vec<String>,
    pub reachable: Vec<(String, u32)>,
    pub contradicted_claim_ids: HashSet<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankingClaim {
    pub id: String,
    pub kind: ClaimKind,
    pub verification_status: VerificationStatus,
    pub subject_node_ids: Vec<String>,
    pub authority: UnitScore,
    pub freshness: UnitScore,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    StaticallyVerified,
    RuntimeVerified,
    Tested,
    Documented,
    Inferred,
    Unverified,
    Contradicted,
    Deprecated,
}

impl VerificationStatus {
    fn details(&self) -> (&str, f64) {
        match self {
            Self::StaticallyVerified => ("statically_verified", 1.0),
            Self::RuntimeVerified => ("runtime_verified", 0.95),
            Self::Tested => ("tested", 0.85),
            Self::Documented => ("documented", 0.5),
            Self::Inferred => ("inferred", 0.3),
            Self::Unverified => ("unverified", 0.15),
            Self::Contradicted => ("contradicted", 0.1),
            Self::Deprecated => ("deprecated", 0.05),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankingNode {
    pub id: String,
    pub kind: NodeKind,
    pub bounded_context: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankingTask {
    pub bounded_contexts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RankingPolicy {
    pub question_kind: QuestionKind,
    #[serde(default)]
    pub disallowed_statuses: Vec<VerificationStatus>,
    pub required_verification_statuses: Option<Vec<VerificationStatus>>,
    pub preferred_claim_kinds: Vec<ClaimKind>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    Contract,
    Invariant,
    Decision,
    Capability,
    Behavior,
    Risk,
    Ownership,
    Deprecation,
    Assumption,
}

impl ClaimKind {
    fn name(self) -> &'static str {
        match self {
            Self::Contract => "contract",
            Self::Invariant => "invariant",
            Self::Decision => "decision",
            Self::Capability => "capability",
            Self::Behavior => "behavior",
            Self::Risk => "risk",
            Self::Ownership => "ownership",
            Self::Deprecation => "deprecation",
            Self::Assumption => "assumption",
        }
    }
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    PublicApi,
    Persistence,
    BusinessRule,
    RuntimeBehavior,
    HistoricalReason,
    Style,
    Security,
}

impl QuestionKind {
    fn name(self) -> &'static str {
        match self {
            Self::PublicApi => "public_api",
            Self::Persistence => "persistence",
            Self::BusinessRule => "business_rule",
            Self::RuntimeBehavior => "runtime_behavior",
            Self::HistoricalReason => "historical_reason",
            Self::Style => "style",
            Self::Security => "security",
        }
    }
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Repository,
    Package,
    Module,
    Symbol,
    Type,
    Function,
    Class,
    Interface,
    Enum,
    Test,
    Migration,
    Document,
    Contract,
    Invariant,
    Capability,
    BoundedContext,
    Decision,
    Risk,
    ExternalIntegration,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(try_from = "f64")]
pub struct UnitScore(f64);

impl TryFrom<f64> for UnitScore {
    type Error = &'static str;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        if !(0.0..=1.0).contains(&value) {
            return Err("score must lie in [0, 1]");
        }
        Ok(Self(value))
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriorityExplanation {
    pub target_id: String,
    pub target_kind: TargetKind,
    pub score: f64,
    pub eligible: bool,
    pub role_match: f64,
    pub authority: f64,
    pub graph_reachability: f64,
    pub verification_strength: f64,
    pub freshness: f64,
    pub contradiction_penalty: f64,
    pub gates: [PriorityGate; 5],
    pub explanation: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Claim,
}

#[derive(Debug, Serialize)]
pub struct PriorityGate {
    pub name: GateName,
    pub passed: bool,
    pub reason: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateName {
    StatusAllowed,
    ContradictionResolved,
    WithinBoundedContext,
    VerificationSufficient,
    ReachableFromEntrypoint,
}

impl GateName {
    fn name(&self) -> &'static str {
        match self {
            Self::StatusAllowed => "status-allowed",
            Self::ContradictionResolved => "contradiction-resolved",
            Self::WithinBoundedContext => "within-bounded-context",
            Self::VerificationSufficient => "verification-sufficient",
            Self::ReachableFromEntrypoint => "reachable-from-entrypoint",
        }
    }
}

fn gate(
    name: GateName,
    passed: bool,
    accepted: impl FnOnce() -> String,
    rejected: impl FnOnce() -> String,
) -> PriorityGate {
    PriorityGate {
        name,
        passed,
        reason: if passed { accepted() } else { rejected() },
    }
}

fn code_node(node: &&RankingNode) -> bool {
    matches!(
        node.kind,
        NodeKind::Function
            | NodeKind::Class
            | NodeKind::Interface
            | NodeKind::Type
            | NodeKind::Enum
            | NodeKind::Module
    )
}

fn preferences_index(kinds: &[ClaimKind], kind: ClaimKind) -> f64 {
    kinds
        .iter()
        .position(|candidate| *candidate == kind)
        .map_or(-1.0, |index| index as f64)
}

fn fixed(value: f64, precision: usize) -> String {
    let value = if value == 0.0 { 0.0 } else { value };
    let dyadic_scaled = value * if precision == 2 { 8.0 } else { 16.0 };
    let adjusted = if dyadic_scaled % 2.0 == 1.0 {
        value.next_up()
    } else {
        value
    };
    format!("{adjusted:.precision$}")
}

fn evaluate(
    claim: &RankingClaim,
    batch: &PriorityBatch,
    nodes: &HashMap<&String, &RankingNode>,
    reachable: &HashMap<&String, u32>,
) -> Result<PriorityExplanation, String> {
    let policy = &batch.policy;
    let question = policy.question_kind.name();
    let (status, strength) = claim.verification_status.details();
    let status_allowed = !policy
        .disallowed_statuses
        .contains(&claim.verification_status);
    let contradicted = batch.contradicted_claim_ids.contains(&claim.id)
        || claim.verification_status == VerificationStatus::Contradicted;
    let subjects: Vec<&RankingNode> = claim
        .subject_node_ids
        .iter()
        .filter_map(|id| nodes.get(id).copied())
        .collect();
    let code_anchored = subjects.iter().any(code_node);
    let subject_contexts: Vec<_> = subjects
        .iter()
        .filter_map(|node| node.bounded_context.as_deref())
        .collect();
    let task_contexts = &batch.task_frame.bounded_contexts;
    let in_context = task_contexts.is_empty()
        || subject_contexts.is_empty()
        || subject_contexts
            .iter()
            .any(|subject| task_contexts.iter().any(|task| task == subject));
    let required = policy.required_verification_statuses.as_ref();
    let verification_ok =
        required.is_none_or(|required| required.contains(&claim.verification_status));
    let hop = claim
        .subject_node_ids
        .iter()
        .filter_map(|id| reachable.get(id).copied())
        .min();
    let reachable_ok = !code_anchored || batch.entrypoints.is_empty() || hop.is_some();
    let gates = [
        gate(
            GateName::StatusAllowed,
            status_allowed,
            || format!("status \"{status}\" is permitted for a {question} question"),
            || format!("status \"{status}\" is disallowed for a {question} question"),
        ),
        gate(
            GateName::ContradictionResolved,
            !contradicted,
            || "no unresolved contradiction on this claim".into(),
            || "claim is part of an unresolved contradiction and cannot be authoritative".into(),
        ),
        gate(
            GateName::WithinBoundedContext,
            in_context,
            || "claim is within the selected bounded context".into(),
            || {
                format!(
                    "claim lives in [{}], outside the selected [{}]",
                    subject_contexts.join(", "),
                    task_contexts.join(", ")
                )
            },
        ),
        gate(
            GateName::VerificationSufficient,
            verification_ok,
            || "verification level meets the bar for this question".into(),
            || {
                format!(
                    "a {question} question requires one of [{}], got \"{status}\"",
                    required.map_or_else(String::new, |values| values
                        .iter()
                        .map(|value| value.details().0)
                        .collect::<Vec<_>>()
                        .join(", "))
                )
            },
        ),
        gate(
            GateName::ReachableFromEntrypoint,
            reachable_ok,
            || {
                if code_anchored {
                    format!(
                        "reachable from a task entrypoint ({} hop(s))",
                        hop.unwrap_or(0)
                    )
                } else {
                    "not code-anchored; reachability gate not applicable".into()
                }
            },
            || "code claim is not reachable from any task-relevant entrypoint".into(),
        ),
    ];
    let eligible = gates.iter().all(|gate| gate.passed);
    let role = role_match_score(
        preferences_index(&policy.preferred_claim_kinds, claim.kind),
        policy.preferred_claim_kinds.len() as f64,
    )?;
    let reachability = match hop {
        Some(hop) => reachability_score(Some(f64::from(hop)))?,
        None if code_anchored => 0.0,
        None => 0.3,
    };
    let penalty = if contradicted { 0.5 } else { 0.0 };
    let score = if eligible {
        clamp01(
            0.25 * role
                + 0.25 * claim.authority.0
                + 0.15 * reachability
                + 0.2 * strength
                + 0.15 * claim.freshness.0
                - penalty,
        )?
    } else {
        0.0
    };
    let explanation = if eligible {
        vec![
            format!(
                "Selected for a {question} question (score {}).",
                fixed(score, 3)
            ),
            format!(
                "role match {} (kind \"{}\"), authority {}, verification {}, reachability {}, freshness {}.",
                fixed(role, 2),
                claim.kind.name(),
                fixed(claim.authority.0, 2),
                fixed(strength, 2),
                fixed(reachability, 2),
                fixed(claim.freshness.0, 2)
            ),
        ]
    } else {
        let failed: Vec<_> = gates
            .iter()
            .filter_map(|gate| (!gate.passed).then_some(gate.name.name()))
            .collect();
        vec![format!("Eliminated by gate(s): {}.", failed.join(", "))]
    };
    Ok(PriorityExplanation {
        target_id: claim.id.clone(),
        target_kind: TargetKind::Claim,
        score,
        eligible,
        role_match: role,
        authority: claim.authority.0,
        graph_reachability: reachability,
        verification_strength: strength,
        freshness: claim.freshness.0,
        contradiction_penalty: penalty,
        gates,
        explanation,
    })
}

pub fn evaluate_priority_batch(batch: &PriorityBatch) -> Result<Vec<PriorityExplanation>, String> {
    let nodes = batch.nodes.iter().map(|node| (&node.id, node)).collect();
    let reachable = batch
        .reachable
        .iter()
        .map(|(id, distance)| (id, *distance))
        .collect();
    batch
        .claims
        .iter()
        .map(|claim| evaluate(claim, batch, &nodes, &reachable))
        .collect()
}

pub fn evaluate_pack_priority(
    batch: &PriorityBatch,
) -> Result<(Vec<PriorityExplanation>, PackPrioritySelection), String> {
    let explanations = evaluate_priority_batch(batch)?;
    let selection = select_pack_priority(
        batch
            .claims
            .iter()
            .map(|claim| (claim.id.as_str(), claim.kind == ClaimKind::Invariant)),
        explanations.iter().map(|explanation| {
            (
                explanation.target_id.as_str(),
                explanation.eligible,
                explanation.score,
            )
        }),
    );
    Ok((explanations, selection))
}

#[cfg(test)]
mod tests {
    use super::{UnitScore, fixed};

    #[test]
    fn rounds_exact_half_ties_up() {
        assert_eq!(fixed(0.125, 2), "0.13");
        assert_eq!(fixed(0.0625, 3), "0.063");
        assert_eq!(fixed(0.075, 2), "0.07");
        assert_eq!(fixed(-0.0, 2), "0.00");
    }

    #[test]
    fn refuses_unit_scores_outside_the_closed_interval() {
        assert!(UnitScore::try_from(f64::NAN).is_err());
        assert!(UnitScore::try_from(1.01).is_err());
        assert!(UnitScore::try_from(-0.01).is_err());
        assert!(UnitScore::try_from(0.0).is_ok());
        assert!(UnitScore::try_from(1.0).is_ok());
    }
}
