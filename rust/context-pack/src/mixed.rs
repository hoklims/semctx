//! Non-certifying navigation for an ordinary, fresh mixed graph.
use super::{
    PackError, TaskFrame, VERSION_MANIFEST, array, line_number, strings, text, unique_records,
};
use context_priority::guidance::{PackGuidanceInput, build_pack_guidance};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, PackError>;

fn paths<'a>(
    calls: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    seeds: &BTreeSet<&'a str>,
    nodes: &std::collections::HashMap<&str, &Value>,
) -> Vec<Value> {
    let mut found = Vec::new();
    for &seed in seeds {
        let mut pending = vec![vec![seed]];
        while let Some(route) = pending.pop() {
            let last = *route.last().expect("nonempty path");
            let next = calls
                .get(last)
                .into_iter()
                .flatten()
                .filter(|id| !route.contains(id))
                .collect::<Vec<_>>();
            if route.len() >= 5 || next.is_empty() {
                if route.len() == 1 {
                    continue;
                }
                let names = route
                    .iter()
                    .map(|id| nodes[id]["name"].as_str().unwrap_or(id))
                    .collect::<Vec<_>>();
                found.push(json!({"nodeIds":route,"edgeKinds":vec!["calls";route.len()-1],"description":names.join(" → ")}));
                if found.len() == 25 {
                    return found;
                }
            } else {
                for &&id in next.iter().rev() {
                    let mut longer = route.clone();
                    longer.push(id);
                    pending.push(longer);
                }
            }
        }
    }
    found
}

pub fn build_mixed_context_pack(rows: &Value, frame: &Value, now: &str) -> Result<Value> {
    let task = TaskFrame::read(frame, now)?;
    let (question, _) = task.policy()?;
    let nodes = unique_records(&rows["graph"]["nodes"])?;
    let evidence = unique_records(&rows["evidence"])?;
    let edges = array(&rows["graph"]["edges"])?;
    let query = format!(
        "{} {} {}",
        text(frame, "rawTask")?,
        task.capabilities.join(" "),
        task.hard_invariants.join(" ")
    )
    .to_lowercase();
    let keywords = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 4)
        .collect::<BTreeSet<_>>();
    let mut markers = BTreeSet::new();
    for (&id, node) in &nodes {
        if matches!(
            node["kind"].as_str(),
            Some("capability" | "invariant" | "risk" | "contract")
        ) && text(node, "name")?
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| keywords.contains(w))
        {
            markers.insert(id);
        }
    }
    if markers.is_empty() {
        return Err(PackError::UnsupportedTask);
    }
    let mut seeds = BTreeSet::new();
    let mut calls = BTreeMap::<&str, BTreeSet<&str>>::new();
    for edge in edges {
        let (from, to) = (text(edge, "from")?, text(edge, "to")?);
        let source = nodes.get(from).ok_or(PackError::MissingEvidence)?;
        let target = nodes.get(to).ok_or(PackError::MissingEvidence)?;
        if source["kind"] != "function" {
            continue;
        }
        if edge["kind"] == "calls" && target["kind"] == "function" {
            calls.entry(from).or_default().insert(to);
        } else if matches!(
            edge["kind"].as_str(),
            Some("constrained_by" | "implements_capability" | "related_to" | "declares")
        ) && markers.contains(to)
        {
            seeds.insert(from);
        }
    }
    if seeds.is_empty() {
        return Err(PackError::UnsupportedTask);
    }
    // A task can name a risk without using the exact capability label
    // attached to the caller. Include only direct function callers of a
    // matched operation. Test modules are handled separately below.
    let callers = calls
        .iter()
        .filter(|(_, targets)| !targets.is_disjoint(&seeds))
        .map(|(&caller, _)| caller)
        .collect::<Vec<_>>();
    seeds.extend(callers);
    let routes = paths(&calls, &seeds, &nodes);
    let mut primary = seeds.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    for route in &routes {
        primary.extend(strings(&route["nodeIds"])?);
    }
    let mut reads = BTreeMap::<&str, BTreeSet<String>>::new();
    let mut tests = BTreeSet::new();
    let mut related = BTreeSet::new();
    for edge in edges {
        let (from, to) = (text(edge, "from")?, text(edge, "to")?);
        if edge["kind"] == "tested_by" && primary.contains(from) && nodes[to]["kind"] == "test" {
            tests.insert(to);
        }
        if primary.contains(from)
            && matches!(
                edge["kind"].as_str(),
                Some("implements_capability" | "constrained_by" | "related_to")
            )
        {
            markers.insert(to);
        }
    }
    for edge in edges {
        let (from, to) = (text(edge, "from")?, text(edge, "to")?);
        let source = nodes[from];
        if markers.contains(to)
            && matches!(source["kind"].as_str(), Some("migration" | "document"))
            && matches!(edge["kind"].as_str(), Some("documents" | "related_to"))
            && source["metadata"]["deprecated"] != true
            && !array(&source["tags"])?.iter().any(|t| t == "deprecated")
        {
            related.insert(from);
        }
    }
    let mut referenced = BTreeSet::new();
    let mut test_evidence = BTreeMap::<&str, Vec<String>>::new();
    for id in primary
        .iter()
        .map(String::as_str)
        .chain(related.iter().copied())
        .chain(tests.iter().copied())
    {
        let node = nodes[id];
        let path = text(node, "filePath")?;
        for source in array(&node["evidence"])? {
            if source["filePath"] != path {
                return Err(PackError::MissingEvidence);
            }
            let ev = format!(
                "ev:{}:{path}:{}:{}",
                text(source, "sourceKind")?,
                line_number(source, "startLine")?,
                line_number(source, "endLine")?
            );
            if !tests.contains(id) {
                reads.entry(path).or_default().insert(ev.clone());
            } else {
                test_evidence.entry(id).or_default().push(ev.clone());
            }
            referenced.insert(ev);
        }
    }
    let mut contradictions = Vec::new();
    for claim in array(&rows["claims"])? {
        if claim["verificationStatus"] == "contradicted"
            && strings(&claim["subjectNodeIds"])?.iter().any(|id| {
                markers.contains(id.as_str())
                    || related.contains(id.as_str())
                    || primary.contains(id)
            })
        {
            referenced.extend(strings(&claim["evidenceIds"])?);
            contradictions.push(claim);
        }
    }
    let records = referenced
        .iter()
        .map(|id| {
            evidence
                .get(id.as_str())
                .copied()
                .ok_or(PackError::MissingEvidence)
        })
        .collect::<Result<Vec<_>>>()?;
    let reads=reads.into_iter().map(|(path,ids)|json!({"path":path,"priority":"high","reason":"Reached from the task through a recorded relationship","evidenceIds":ids})).collect::<Vec<_>>();
    let guidance = build_pack_guidance(PackGuidanceInput {
        missing_capabilities: task
            .capabilities
            .into_iter()
            .filter(|name| !markers.iter().any(|id| nodes[id]["name"] == *name))
            .collect(),
        missing_invariants: task
            .hard_invariants
            .into_iter()
            .filter(|name| !markers.iter().any(|id| nodes[id]["name"] == *name))
            .collect(),
        inferred_invariants: vec![],
        unverified_hypotheses: task
            .hypotheses
            .into_iter()
            .filter(|h| h.status == "unverified")
            .map(|h| h.statement)
            .collect(),
        risk_surfaces: task.risk_surfaces,
        task_mode: task.mode,
        entrypoints: seeds.iter().map(|s| s.to_string()).collect(),
        relevant_tests: tests
            .iter()
            .map(|id| {
                Ok(context_priority::guidance::GuidanceTest {
                    id: (*id).to_owned(),
                    file_path: context_priority::guidance::GuidanceTestPath::Path(
                        text(nodes[id], "filePath")?.to_owned(),
                    ),
                    evidence_ids: test_evidence.remove(id).ok_or(PackError::MissingEvidence)?,
                })
            })
            .collect::<Result<_>>()?,
        hard_constraints: vec![],
    });
    let manifest: Value =
        serde_json::from_str(VERSION_MANIFEST).map_err(|_| PackError::UnsupportedFacts)?;
    Ok(
        json!({"taskFrame":frame,"hardConstraints":[],"authoritativeClaims":[],
        "primaryNodes":primary.iter().map(|id|nodes[id.as_str()]).collect::<Vec<_>>(),
        "secondaryNodes":related.iter().map(|id|nodes[id]).collect::<Vec<_>>(),
        "relevantTests":tests.iter().map(|id|nodes[id]).collect::<Vec<_>>(),
        "recommendedReads":reads,"contradictions":contradictions,"impactPaths":routes,
        "unknowns":guidance.unknowns,"verificationPlan":guidance.verification_plan,
        "generatedAt":now,"evidence":records,"priorityExplanations":[],
        "meta":{"taskId":task.id,"questionKind":question,"deterministic":true,
        "generator":format!("semctx@{}",text(&manifest,"version")?),"candidateProviders":[],
        "warnings":["Private static navigation. Call paths are bounded to five nodes and 25 paths. No claim has been promoted to authority."]}}),
    )
}
