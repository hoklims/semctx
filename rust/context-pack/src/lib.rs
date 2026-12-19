#![forbid(unsafe_code)]

mod declarations;
mod mixed;
pub use mixed::{build_mixed_context_pack, build_targeted_context_pack};
mod render;
mod task;

pub use render::{ContextPackArtifacts, render_context_console, render_context_pack};

pub use declarations::{build_python_context_pack, build_typescript_context_pack};

use context_priority::guidance::{GuidanceConstraint, PackGuidanceInput, build_pack_guidance};
use context_priority::{PriorityBatch, RankingTask, evaluate_pack_priority};
use serde::Deserialize as _;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use task::{TaskFrame, slug_id};

#[derive(Debug)]
pub enum PackError {
    UnsupportedProvider,
    UnsupportedTask,
    UnsupportedPack,
    UnsupportedFacts,
    MissingEvidence,
    Ranking(String),
}

impl std::fmt::Display for PackError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedProvider => {
                formatter.write_str("semantic provider outside native context pack scope")
            }
            Self::UnsupportedTask => {
                formatter.write_str("task frame outside native context pack scope")
            }
            Self::UnsupportedPack => {
                formatter.write_str("context pack shape outside native rendering scope")
            }
            Self::UnsupportedFacts => {
                formatter.write_str("repository facts outside native context pack scope")
            }
            Self::MissingEvidence => {
                formatter.write_str("context pack references missing repository evidence")
            }
            Self::Ranking(message) => write!(
                formatter,
                "context ranking refused repository facts: {message}"
            ),
        }
    }
}

impl std::error::Error for PackError {}

const PRODUCT_VERSIONS: &str = include_str!("../../assets/product-versions.json");

fn cli_generator() -> Result<String, PackError> {
    let versions: Value =
        serde_json::from_str(PRODUCT_VERSIONS).map_err(|_| PackError::UnsupportedFacts)?;
    Ok(format!("semctx@{}", text(&versions["cli"], "version")?))
}

type RawRecord<'a> = (&'a str, &'a Value);

struct SqlFacts<'a> {
    nodes: HashMap<&'a str, &'a Value>,
    claims: &'a [Value],
    evidence: HashMap<&'a str, &'a Value>,
    migration_edges: Vec<(&'a str, &'a str)>,
}

impl<'a> SqlFacts<'a> {
    fn read(rows: &'a Value) -> Result<Self, PackError> {
        let nodes = unique_records(&rows["graph"]["nodes"])?;
        let repository_nodes = nodes
            .values()
            .filter(|node| node["kind"] == "repository")
            .count();
        if repository_nodes != 1
            || nodes.values().any(|node| match node["kind"].as_str() {
                Some("repository" | "invariant") => node.get("filePath").is_some(),
                Some("migration") => !node["filePath"]
                    .as_str()
                    .is_some_and(|path| sql_path(path) && node["id"] == format!("mig:{path}")),
                _ => true,
            })
        {
            return Err(PackError::UnsupportedFacts);
        }
        let edges = unique_records(&rows["graph"]["edges"])?;
        let mut migration_edges = Vec::new();
        for edge in edges.values() {
            let from = text(edge, "from")?;
            let to = text(edge, "to")?;
            let source = nodes.get(from).ok_or(PackError::UnsupportedFacts)?;
            let target = nodes.get(to).ok_or(PackError::UnsupportedFacts)?;
            if source["kind"] != "migration" {
                return Err(PackError::UnsupportedFacts);
            }
            match edge["kind"].as_str() {
                Some("belongs_to") if target["kind"] == "repository" => (),
                Some("related_to") if target["kind"] == "invariant" => {
                    migration_edges.push((from, to))
                }
                _ => return Err(PackError::UnsupportedFacts),
            }
        }
        let claims = array(&rows["claims"])?;
        let _claim_ids = unique_records(&rows["claims"])?;
        for claim in claims {
            if claim["kind"] != "invariant"
                || !array(&claim["subjectNodeIds"])?.iter().all(|id| {
                    id.as_str()
                        .and_then(|id| nodes.get(id))
                        .is_some_and(|node| node["kind"] == "invariant")
                })
                || claim["confidence"]
                    .as_f64()
                    .filter(|value| (0.0..=1.0).contains(value))
                    .is_none()
            {
                return Err(PackError::UnsupportedFacts);
            }
        }
        let evidence = unique_records(&rows["evidence"])?;
        Ok(Self {
            nodes,
            claims,
            evidence,
            migration_edges,
        })
    }
}

fn unique_records(value: &Value) -> Result<HashMap<&str, &Value>, PackError> {
    let records = array(value)?;
    let mapping: HashMap<_, _> = records
        .iter()
        .map(|record| {
            let id = text(record, "id")?;
            if id.is_empty() {
                return Err(PackError::UnsupportedFacts);
            }
            Ok((id, record))
        })
        .collect::<Result<_, _>>()?;
    if mapping.len() != records.len() {
        return Err(PackError::UnsupportedFacts);
    }
    Ok(mapping)
}

fn array(value: &Value) -> Result<&[Value], PackError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or(PackError::UnsupportedFacts)
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, PackError> {
    value[field].as_str().ok_or(PackError::UnsupportedFacts)
}

fn sql_path(path: &str) -> bool {
    path.ends_with(".sql")
        && !path.contains(['\\', ':'])
        && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
}

fn line_number(value: &Value, name: &str) -> Result<u64, PackError> {
    value.get(name).map_or(Ok(0), |field| {
        field.as_u64().ok_or(PackError::UnsupportedFacts)
    })
}

fn node_evidence_ids_for_path(
    node: &Value,
    accepts_path: impl Fn(&str) -> bool,
) -> Result<Vec<String>, PackError> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for reference in array(&node["evidence"])? {
        let path = text(reference, "filePath")?;
        let kind = text(reference, "sourceKind")?;
        if !accepts_path(path) || kind != "code" {
            return Err(PackError::UnsupportedFacts);
        }
        let start = line_number(reference, "startLine")?;
        let end = line_number(reference, "endLine")?;
        let id = format!("ev:{kind}:{path}:{start}:{end}");
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn ordered_records<'a>(records: impl Iterator<Item = RawRecord<'a>>) -> Vec<RawRecord<'a>> {
    let mut items: Vec<_> = records.collect();
    items.sort_by(|(left, _), (right, _)| compare_ids(left, right));
    items
}

fn compare_ids(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

pub fn build_sql_context_pack(
    rows: &Value,
    task_frame: &Value,
    now: &str,
    semantic_provider: &str,
) -> Result<Value, PackError> {
    if semantic_provider != "none" {
        return Err(PackError::UnsupportedProvider);
    }
    let task = TaskFrame::read(task_frame, now)?;
    let (question, policy) = task.policy()?;
    let facts = SqlFacts::read(rows)?;
    let mut missing_invariants = Vec::new();
    let mut primary = HashSet::new();
    for invariant in &task.hard_invariants {
        let id = slug_id("inv", invariant);
        if let Some((id, _)) = facts
            .nodes
            .get_key_value(id.as_str())
            .filter(|(_, node)| node["kind"] == "invariant")
        {
            primary.insert(*id);
        } else {
            missing_invariants.push(invariant.clone());
        }
    }
    let migrations = facts
        .migration_edges
        .iter()
        .filter(|(_, to)| primary.contains(to))
        .map(|(from, _)| *from)
        .collect::<HashSet<_>>();
    primary.extend(migrations.iter().copied());
    let primary_nodes: Vec<_> =
        ordered_records(primary.into_iter().map(|id| (id, facts.nodes[id])))
            .into_iter()
            .map(|(_, node)| node)
            .collect();

    let mut contradictions: Vec<_> = facts
        .claims
        .iter()
        .filter(|claim| {
            matches!(
                claim["verificationStatus"].as_str(),
                Some("deprecated" | "contradicted")
            )
        })
        .collect();
    contradictions.sort_by(|left, right| {
        right["confidence"]
            .as_f64()
            .partial_cmp(&left["confidence"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                compare_ids(
                    left["id"].as_str().unwrap_or_default(),
                    right["id"].as_str().unwrap_or_default(),
                )
            })
    });
    let ranking = PriorityBatch {
        claims: serde_json::from_value(rows["claims"].clone())
            .map_err(|_| PackError::UnsupportedFacts)?,
        nodes: serde_json::from_value(rows["graph"]["nodes"].clone())
            .map_err(|_| PackError::UnsupportedFacts)?,
        task_frame: RankingTask {
            bounded_contexts: task.bounded_contexts.clone(),
        },
        policy,
        entrypoints: Vec::new(),
        reachable: Vec::new(),
        contradicted_claim_ids: contradictions
            .iter()
            .map(|claim| text(claim, "id").map(str::to_owned))
            .collect::<Result<_, _>>()?,
    };
    let (explanations, selection) = evaluate_pack_priority(&ranking).map_err(PackError::Ranking)?;
    let hard_constraints: Vec<_> = selection
        .hard_constraints
        .iter()
        .map(|&index| &facts.claims[index])
        .collect();
    let authoritative: Vec<_> = selection
        .authoritative_claims
        .iter()
        .map(|&index| &facts.claims[index])
        .collect();

    let mut referenced = HashSet::new();
    for claim in hard_constraints
        .iter()
        .chain(&authoritative)
        .chain(&contradictions)
    {
        referenced.extend(strings(&claim["evidenceIds"])?);
    }
    let mut reads = Vec::new();
    for node in &primary_nodes {
        let ids = node_evidence_ids_for_path(node, sql_path)?;
        referenced.extend(ids.iter().cloned());
        if migrations.contains(text(node, "id")?) {
            reads.push((text(node, "filePath")?, ids));
        }
    }
    reads.sort_by(|(left, _), (right, _)| compare_ids(left, right));
    reads.dedup_by(|(left, _), (right, _)| left == right);
    let recommended_reads = reads.into_iter().map(|(path, ids)| json!({
        "path":path, "reason":"defines the persistence schema for the invariant", "priority":"high", "evidenceIds": ids
    })).collect::<Vec<_>>();
    let evidence = referenced
        .iter()
        .map(|id| {
            facts
                .evidence
                .get_key_value(id.as_str())
                .map(|(id, record)| (*id, *record))
                .ok_or(PackError::MissingEvidence)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let evidence: Vec<_> = ordered_records(evidence.into_iter())
        .into_iter()
        .map(|(_, record)| record)
        .collect();

    let guidance = build_pack_guidance(PackGuidanceInput {
        missing_capabilities: task.capabilities,
        missing_invariants,
        inferred_invariants: hard_constraints
            .iter()
            .filter(|claim| claim["verificationStatus"] == "inferred")
            .map(|claim| text(claim, "statement").map(str::to_owned))
            .collect::<Result<_, _>>()?,
        unverified_hypotheses: task
            .hypotheses
            .into_iter()
            .filter(|hypothesis| hypothesis.status == "unverified")
            .map(|hypothesis| hypothesis.statement)
            .collect(),
        risk_surfaces: task.risk_surfaces,
        task_mode: task.mode,
        entrypoints: Vec::new(),
        relevant_tests: Vec::new(),
        hard_constraints: hard_constraints
            .iter()
            .map(|claim| {
                Ok(GuidanceConstraint {
                    statement: text(claim, "statement")?.to_owned(),
                    subject_node_ids: strings(&claim["subjectNodeIds"])?,
                    evidence_ids: strings(&claim["evidenceIds"])?,
                })
            })
            .collect::<Result<_, _>>()?,
    });
    let mut explanations = serde_json::to_value(
        selection
            .ordered_explanations
            .iter()
            .map(|&index| &explanations[index])
            .collect::<Vec<_>>(),
    )
    .map_err(|_| PackError::UnsupportedFacts)?;
    for explanation in explanations
        .as_array_mut()
        .ok_or(PackError::UnsupportedFacts)?
    {
        for value in explanation
            .as_object_mut()
            .ok_or(PackError::UnsupportedFacts)?
            .values_mut()
        {
            match value.as_f64() {
                Some(0.0) => *value = json!(0),
                Some(1.0) => *value = json!(1),
                _ => (),
            }
        }
    }
    let generator = cli_generator()?;
    Ok(json!({
        "taskFrame": task_frame,
        "hardConstraints": hard_constraints,
        "authoritativeClaims": authoritative,
        "primaryNodes": primary_nodes,
        "secondaryNodes": [],
        "impactPaths": [],
        "relevantTests": [],
        "contradictions": contradictions,
        "unknowns": guidance.unknowns,
        "recommendedReads": recommended_reads,
        "verificationPlan": guidance.verification_plan,
        "generatedAt": now,
        "evidence": evidence,
        "priorityExplanations": explanations,
        "meta": { "taskId": task.id, "questionKind": question, "deterministic": true, "generator": generator,
          "candidateProviders": [], "warnings": ["No task entrypoint could be resolved; reachability gate is inactive."] }
    }))
}

fn strings(value: &Value) -> Result<Vec<String>, PackError> {
    Vec::<String>::deserialize(value).map_err(|_| PackError::UnsupportedFacts)
}
