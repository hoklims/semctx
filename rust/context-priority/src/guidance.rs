use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackGuidanceInput {
    pub missing_capabilities: Vec<String>,
    pub missing_invariants: Vec<String>,
    pub inferred_invariants: Vec<String>,
    pub unverified_hypotheses: Vec<String>,
    pub risk_surfaces: Vec<String>,
    pub task_mode: String,
    pub entrypoints: Vec<String>,
    pub relevant_tests: Vec<GuidanceTest>,
    pub hard_constraints: Vec<GuidanceConstraint>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidanceTest {
    pub id: String,
    #[serde(default)]
    pub file_path: GuidanceTestPath,
    pub evidence_ids: Vec<String>,
}

#[derive(Default)]
pub enum GuidanceTestPath {
    #[default]
    Absent,
    Null,
    Path(String),
}

impl<'de> Deserialize<'de> for GuidanceTestPath {
    fn deserialize<D: serde::Deserializer<'de>>(parser: D) -> Result<Self, D::Error> {
        Ok(match Option::<String>::deserialize(parser)? {
            Some(path) => Self::Path(path),
            None => Self::Null,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidanceConstraint {
    pub statement: String,
    pub subject_node_ids: Vec<String>,
    pub evidence_ids: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackGuidance {
    pub unknowns: Vec<String>,
    pub verification_plan: VerificationPlan,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationPlan {
    pub steps: Vec<VerificationStep>,
    pub required_tests: Vec<Option<String>>,
    pub notes: [&'static str; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationStep {
    pub description: String,
    pub kind: VerificationKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<&'static str>,
    pub target_node_ids: Vec<String>,
    pub evidence_ids: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationKind {
    RunTest,
    StaticCheck,
    Reproduce,
}

pub fn build_pack_guidance(input: PackGuidanceInput) -> PackGuidance {
    let concurrency_risk = input.risk_surfaces.iter().any(|risk| {
        let risk = risk.to_ascii_lowercase();
        ["concurr", "race", "lock", "atomic"]
            .iter()
            .any(|marker| risk.contains(marker))
    });
    let mut unknowns = Vec::new();
    for capability in &input.missing_capabilities {
        unknowns.push(format!(
            "Capability \"{capability}\" referenced by the task was not found in the graph."
        ));
    }
    for invariant in &input.missing_invariants {
        unknowns.push(format!(
            "Invariant \"{invariant}\" referenced by the task was not found in the graph."
        ));
    }
    for statement in &input.inferred_invariants {
        unknowns.push(format!(
            "Invariant \"{statement}\" is only inferred (no test proves it)."
        ));
    }
    for statement in &input.unverified_hypotheses {
        unknowns.push(format!("Hypothesis not yet verified: {statement}"));
    }
    if concurrency_risk {
        unknowns.push("Static analysis cannot prove a concurrency race; confirm the behaviour by running or reading the affected path under concurrent execution.".into());
    }
    let mut seen = HashSet::new();
    unknowns.retain(|entry| seen.insert(entry.clone()));
    PackGuidance {
        unknowns,
        verification_plan: build_verification_plan(input, concurrency_risk),
    }
}

fn build_verification_plan(input: PackGuidanceInput, concurrency_risk: bool) -> VerificationPlan {
    let mut steps = Vec::new();
    let mut required_tests = Vec::new();
    if !input.relevant_tests.is_empty() {
        let mut target_node_ids = Vec::new();
        let mut evidence_ids = Vec::new();
        for test in input.relevant_tests {
            target_node_ids.push(test.id);
            evidence_ids.extend(test.evidence_ids);
            match test.file_path {
                GuidanceTestPath::Absent => {}
                GuidanceTestPath::Null => required_tests.push(None),
                GuidanceTestPath::Path(path) => required_tests.push(Some(path)),
            }
        }
        steps.push(VerificationStep {
            description: "Run the tests that cover the touched code paths; they must stay green."
                .into(),
            kind: VerificationKind::RunTest,
            command: Some("bun run test"),
            target_node_ids,
            evidence_ids,
        });
    }
    for claim in input.hard_constraints {
        steps.push(VerificationStep {
            description: format!("Statically re-check the invariant: {}", claim.statement),
            kind: VerificationKind::StaticCheck,
            command: None,
            target_node_ids: claim.subject_node_ids,
            evidence_ids: claim.evidence_ids,
        });
    }
    if input.task_mode == "bugfix" {
        steps.push(reproduction(
            "Add and run a reproduction that demonstrates the observed behaviour and proves the expected behaviour after the fix.",
            input.entrypoints.clone(),
        ));
    }
    if concurrency_risk && !input.entrypoints.is_empty() {
        steps.push(reproduction(
            "Add and run a reproduction test exercising concurrent execution on the entrypoints, proving the expected behaviour holds after the fix.",
            input.entrypoints,
        ));
    }
    VerificationPlan {
        steps,
        required_tests,
        notes: [
            "The verification plan is derived from tested_by edges and hard invariants; it is not a substitute for judgement.",
        ],
    }
}

fn reproduction(description: &str, target_node_ids: Vec<String>) -> VerificationStep {
    VerificationStep {
        description: description.into(),
        kind: VerificationKind::Reproduce,
        command: None,
        target_node_ids,
        evidence_ids: Vec::new(),
    }
}
