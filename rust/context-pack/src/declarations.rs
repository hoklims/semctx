use crate::{
    PackError, VERSION_MANIFEST, array, compare_ids, line_number, node_evidence_ids_for_path,
    ordered_records, strings, task::TaskFrame, text, unique_records,
};
use context_priority::guidance::{PackGuidanceInput, build_pack_guidance};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const TASK_STOPWORDS: &[&str] = &[
    "that", "this", "with", "from", "when", "which", "into", "your", "will", "have", "been",
    "they", "then", "than", "else", "does", "need", "should", "make", "change", "update", "were",
    "some", "there", "their", "would", "could", "about", "where", "while",
];

#[derive(Clone, Copy)]
enum DeclarationLanguage {
    TypeScript,
    Python,
}

impl DeclarationLanguage {
    fn path(self) -> fn(&str) -> bool {
        match self {
            Self::TypeScript => |path| path.ends_with(".ts") && !path.ends_with(".d.ts"),
            Self::Python => |path| path.ends_with(".py"),
        }
    }

    fn module_name(self, path: &str) -> &str {
        match self {
            Self::TypeScript => path,
            Self::Python => path.rsplit('/').next().unwrap_or(path),
        }
    }
}

pub fn build_python_context_pack(
    rows: &Value,
    task_frame: &Value,
    now: &str,
    semantic_provider: &str,
) -> Result<Value, PackError> {
    build_declaration_pack(
        rows,
        task_frame,
        now,
        semantic_provider,
        DeclarationLanguage::Python,
    )
}

pub fn build_typescript_context_pack(
    rows: &Value,
    task_frame: &Value,
    now: &str,
    semantic_provider: &str,
) -> Result<Value, PackError> {
    build_declaration_pack(
        rows,
        task_frame,
        now,
        semantic_provider,
        DeclarationLanguage::TypeScript,
    )
}

fn build_declaration_pack(
    rows: &Value,
    task_frame: &Value,
    now: &str,
    semantic_provider: &str,
    language: DeclarationLanguage,
) -> Result<Value, PackError> {
    if semantic_provider != "none" {
        return Err(PackError::UnsupportedProvider);
    }
    let task = TaskFrame::read(task_frame, now)?;
    let (question, _) = task.policy()?;
    let accepts_extension = language.path();
    let accepts_path = |path: &str| accepts_extension(path) && valid_path(path);
    let facts = DeclarationFacts::read(rows, language, accepts_path)?;
    let terms = std::iter::once(text(task_frame, "rawTask")?.to_owned())
        .chain(strings(&task_frame["expectedBehavior"])?)
        .chain(strings(&task_frame["observedBehavior"])?)
        .chain(task.capabilities.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let keywords = terms
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| token.len() >= 4 && !TASK_STOPWORDS.contains(token))
        .collect::<HashSet<_>>();
    let primary: Vec<_> = ordered_records(facts.declarations.keys().copied().filter_map(|id| {
        let node = facts.nodes[id];
        let label =
            format!("{} {}", node["name"].as_str()?, node["filePath"].as_str()?).to_lowercase();
        keywords
            .iter()
            .any(|keyword| label.contains(keyword))
            .then_some((id, node))
    }))
    .into_iter()
    .take(25)
    .collect();
    let primary_ids: HashSet<_> = primary.iter().map(|(id, _)| *id).collect();
    let module_ids: HashSet<_> = primary
        .iter()
        .map(|(id, _)| facts.declarations[id])
        .collect();
    let secondary_modules = ordered_records(module_ids.iter().map(|id| (*id, facts.nodes[id])));
    let secondary_functions = ordered_records(
        facts
            .declarations
            .iter()
            .filter(|(id, owner)| module_ids.contains(**owner) && !primary_ids.contains(**id))
            .map(|(id, _)| (*id, facts.nodes[id])),
    );
    let secondary: Vec<_> = secondary_modules
        .into_iter()
        .chain(secondary_functions)
        .take(15)
        .collect();
    let mut read_paths = HashSet::new();
    let mut reads = Vec::new();
    for (_, node) in &primary {
        let path = text(node, "filePath")?;
        if read_paths.insert(path) {
            reads.push((
                path,
                json!({
                    "path": path, "reason": "function relevant to the task", "priority": "critical",
                    "evidenceIds": node_evidence_ids_for_path(node, accepts_path)?,
                }),
            ));
        }
    }
    reads.sort_by(|(left, _), (right, _)| compare_ids(left, right));
    let mut referenced = HashSet::new();
    for (_, node) in primary.iter().chain(&secondary) {
        referenced.extend(node_evidence_ids_for_path(node, accepts_path)?);
    }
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
    let evidence = ordered_records(evidence.into_iter())
        .into_iter()
        .map(|(_, record)| record)
        .collect::<Vec<_>>();
    let warning = if primary.is_empty() {
        "No task entrypoint could be resolved; reachability gate is inactive."
    } else {
        "No semantic markers matched; entrypoints seeded lexically from task keywords (weaker, name-based signal)."
    };
    let guidance = build_pack_guidance(PackGuidanceInput {
        missing_capabilities: task.capabilities,
        missing_invariants: task.hard_invariants,
        inferred_invariants: Vec::new(),
        unverified_hypotheses: task
            .hypotheses
            .into_iter()
            .filter(|hypothesis| hypothesis.status == "unverified")
            .map(|hypothesis| hypothesis.statement)
            .collect(),
        risk_surfaces: task.risk_surfaces,
        task_mode: task.mode,
        entrypoints: primary.iter().map(|(id, _)| (*id).to_owned()).collect(),
        relevant_tests: Vec::new(),
        hard_constraints: Vec::new(),
    });
    let manifest: Value =
        serde_json::from_str(VERSION_MANIFEST).map_err(|_| PackError::UnsupportedFacts)?;
    Ok(json!({
        "taskFrame": task_frame,
        "hardConstraints": [],
        "authoritativeClaims": [],
        "primaryNodes": primary.into_iter().map(|(_, node)| node).collect::<Vec<_>>(),
        "secondaryNodes": secondary.into_iter().map(|(_, node)| node).collect::<Vec<_>>(),
        "impactPaths": [],
        "relevantTests": [],
        "contradictions": [],
        "unknowns": guidance.unknowns,
        "recommendedReads": reads.into_iter().map(|(_, read)| read).collect::<Vec<_>>(),
        "verificationPlan": guidance.verification_plan,
        "generatedAt": now,
        "evidence": evidence,
        "priorityExplanations": [],
        "meta": { "taskId": task.id, "questionKind": question, "deterministic": true,
          "generator": format!("semctx@{}", text(&manifest, "version")?), "candidateProviders": [], "warnings": [warning] }
    }))
}

struct DeclarationFacts<'a> {
    nodes: HashMap<&'a str, &'a Value>,
    declarations: HashMap<&'a str, &'a str>,
    evidence: HashMap<&'a str, &'a Value>,
}

impl<'a> DeclarationFacts<'a> {
    fn read(
        rows: &'a Value,
        language: DeclarationLanguage,
        accepts_path: impl Fn(&str) -> bool + Copy,
    ) -> Result<Self, PackError> {
        if !array(&rows["claims"])?.is_empty() {
            return Err(PackError::UnsupportedFacts);
        }
        let nodes = unique_records(&rows["graph"]["nodes"])?;
        let evidence = unique_records(&rows["evidence"])?;
        for (&id, record) in &evidence {
            let path = declaration_path(record, accepts_path)?;
            let start = line_number(record, "startLine")?;
            let end = line_number(record, "endLine")?;
            if record["sourceKind"] != "code" || id != format!("ev:code:{path}:{start}:{end}") {
                return Err(PackError::UnsupportedFacts);
            }
        }
        let mut repository = None;
        let mut modules = HashSet::new();
        let mut functions = HashSet::new();
        for (&id, node) in &nodes {
            if node.get("boundedContext").is_some() || !array(&node["tags"])?.is_empty() {
                return Err(PackError::UnsupportedFacts);
            }
            match text(node, "kind")? {
                "repository" if repository.is_none() && node.get("filePath").is_none() => {
                    repository = Some(id);
                }
                "module" => {
                    let path = declaration_path(node, accepts_path)?;
                    if id != format!("mod:{path}")
                        || text(node, "name")? != language.module_name(path)
                    {
                        return Err(PackError::UnsupportedFacts);
                    }
                    modules.insert(id);
                }
                "function" => {
                    let path = declaration_path(node, accepts_path)?;
                    let name = text(node, "name")?;
                    if name.is_empty() || id != format!("sym:function:{path}:{name}") {
                        return Err(PackError::UnsupportedFacts);
                    }
                    functions.insert(id);
                }
                _ => return Err(PackError::UnsupportedFacts),
            }
            check_evidence(node, &evidence, accepts_path)?;
        }
        let repository = repository.ok_or(PackError::UnsupportedFacts)?;
        let edges = unique_records(&rows["graph"]["edges"])?;
        let mut declarations = HashMap::new();
        let mut member_modules = HashSet::new();
        for edge in edges.values() {
            let from = text(edge, "from")?;
            let to = text(edge, "to")?;
            if !modules.contains(from) {
                return Err(PackError::UnsupportedFacts);
            }
            match text(edge, "kind")? {
                "belongs_to" if to == repository && member_modules.insert(from) => (),
                "declares"
                    if functions.contains(to)
                        && nodes[from]["filePath"] == nodes[to]["filePath"]
                        && declarations.insert(to, from).is_none() => {}
                _ => return Err(PackError::UnsupportedFacts),
            }
            check_evidence(edge, &evidence, accepts_path)?;
        }
        if functions.is_empty()
            || declarations.len() != functions.len()
            || member_modules != modules
        {
            return Err(PackError::UnsupportedFacts);
        }
        Ok(Self {
            nodes,
            declarations,
            evidence,
        })
    }
}

fn declaration_path(
    record: &Value,
    accepts_path: impl Fn(&str) -> bool,
) -> Result<&str, PackError> {
    let path = text(record, "filePath")?;
    if !accepts_path(path) {
        return Err(PackError::UnsupportedFacts);
    }
    Ok(path)
}

fn valid_path(path: &str) -> bool {
    !path.contains(['\\', ':']) && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
}

fn check_evidence(
    record: &Value,
    evidence: &HashMap<&str, &Value>,
    accepts_path: impl Fn(&str) -> bool,
) -> Result<(), PackError> {
    for id in node_evidence_ids_for_path(record, accepts_path)? {
        if !evidence.contains_key(id.as_str()) {
            return Err(PackError::MissingEvidence);
        }
    }
    Ok(())
}
