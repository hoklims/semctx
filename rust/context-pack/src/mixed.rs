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
    build(rows, frame, now, None)
}

// Keep the declaration paired with the file it names. Looking for all the
// words in a sentence would let an unrelated function named "after" win.
fn delimiter(c: char) -> bool {
    matches!(
        c,
        '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '«' | '»' | '“' | '”' | '‘' | '’' | '{' | '}'
    )
}

fn source_token(term: &str) -> bool {
    // A competing file with a line or fragment suffix is still a file.
    // The target itself must use an exact unadorned path.
    term.split([':', '#', '?']).any(|part| {
        part.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "ts" | "tsx"
                    | "mts"
                    | "cts"
                    | "js"
                    | "jsx"
                    | "mjs"
                    | "cjs"
                    | "py"
                    | "rs"
                    | "md"
                    | "mdx"
                    | "sql"
            )
        })
    })
}

fn request_target(raw: &str) -> Result<Option<(&str, &str)>> {
    let mut pair = None;
    let (mut symbol, mut prep): (&str, &str) = ("", "");
    for token in raw.split_whitespace() {
        let quoted = token.trim_matches(delimiter);
        if quoted.is_empty() {
            continue;
        }
        let term = quoted
            .trim_end_matches(|c| delimiter(c) || matches!(c, '.' | '?' | '!' | ',' | ';' | ':'));
        let explicit = prep.eq_ignore_ascii_case("in") || prep.eq_ignore_ascii_case("dans");
        // Preserve ordinary prose such as HTTP/2 or "in v2.1". Never let
        // an invalid path trigger the historical Python keyword selector.
        if term.is_empty() && explicit || matches!(quoted, "." | "..") {
            return Err(PackError::UnsupportedTask);
        }
        let path_like = term.contains(['/', '\\', ':', '#'])
            || term
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.chars().any(char::is_alphabetic));
        if source_token(term) || explicit && path_like {
            let path = term.strip_prefix("./").unwrap_or(term);
            if !explicit
                || symbol.is_empty()
                || pair.is_some()
                || path.contains(['\\', ':', '#', '?'])
                || path.split('/').any(|p| matches!(p, "" | "." | ".."))
            {
                return Err(PackError::UnsupportedTask);
            }
            pair = Some((symbol, path));
        }
        (symbol, prep) = (prep, term);
    }
    Ok(pair)
}

/// Resolve a single named function in a repository-relative file. The
/// caller has already replayed the ordinary index and selected its sources.
pub fn build_targeted_context_pack(
    rows: &Value,
    frame: &Value,
    now: &str,
    analyzed: &BTreeSet<String>,
    allow_implicit_python: bool,
) -> Result<Value> {
    let Some((symbol, path)) = request_target(text(frame, "rawTask")?)? else {
        // Preserve the established declaration-only Python request syntax.
        // Its builder rejects non-Python facts, tags and mixed relations.
        if !allow_implicit_python {
            return Err(PackError::UnsupportedTask);
        }
        return super::build_python_context_pack(rows, frame, now, "none");
    };
    if !analyzed.contains(path) {
        return Err(PackError::UnsupportedTask);
    }
    let mut hits = array(&rows["graph"]["nodes"])?
        .iter()
        .filter(|n| n["kind"] == "function" && n["filePath"] == path && n["name"] == symbol);
    let node = hits.next().ok_or(PackError::UnsupportedTask)?;
    if hits.next().is_some() || array(&node["evidence"])?.is_empty() {
        return Err(PackError::UnsupportedTask);
    }
    let id = text(node, "id")?;
    let mut owners = array(&rows["graph"]["edges"])?
        .iter()
        .filter(|e| e["kind"] == "declares" && e["to"] == id);
    let owner = owners.next().ok_or(PackError::MissingEvidence)?;
    if owners.next().is_some() || owner["from"] != format!("mod:{path}") {
        return Err(PackError::MissingEvidence);
    }
    build(rows, frame, now, Some((id, analyzed)))
}

fn build<'a>(
    rows: &'a Value,
    frame: &Value,
    now: &str,
    target: Option<(&'a str, &BTreeSet<String>)>,
) -> Result<Value> {
    let task = TaskFrame::read(frame, now)?;
    let (question, _) = task.policy()?;
    let nodes = unique_records(&rows["graph"]["nodes"])?;
    let evidence = unique_records(&rows["evidence"])?;
    let edges = array(&rows["graph"]["edges"])?;
    let mut markers = BTreeSet::new();
    if target.is_none() {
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
    }
    let eligible = |node: &Value| {
        target.is_none_or(|(_, files)| node["filePath"].as_str().is_some_and(|p| files.contains(p)))
    };
    let mut seeds = BTreeSet::new();
    if let Some((id, _)) = target {
        seeds.insert(id);
    }
    let mut calls = BTreeMap::<&str, BTreeSet<&str>>::new();
    for edge in edges {
        let (from, to) = (text(edge, "from")?, text(edge, "to")?);
        let source = nodes.get(from).ok_or(PackError::MissingEvidence)?;
        let target = nodes.get(to).ok_or(PackError::MissingEvidence)?;
        if source["kind"] != "function" || !eligible(source) {
            continue;
        }
        if edge["kind"] == "calls" && target["kind"] == "function" && eligible(target) {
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
    if target.is_none() {
        let callers = calls
            .iter()
            .filter(|(_, targets)| !targets.is_disjoint(&seeds))
            .map(|(&caller, _)| caller)
            .collect::<Vec<_>>();
        seeds.extend(callers);
    }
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
        if edge["kind"] == "tested_by"
            && primary.contains(from)
            && nodes[to]["kind"] == "test"
            && eligible(nodes[to])
        {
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
        if eligible(source)
            && markers.contains(to)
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
        let sources = array(&node["evidence"])?;
        if target.is_some() && sources.is_empty() {
            return Err(PackError::MissingEvidence);
        }
        for source in sources {
            if source["filePath"] != path {
                return Err(PackError::MissingEvidence);
            }
            let ev = format!(
                "ev:{}:{path}:{}:{}",
                text(source, "sourceKind")?,
                line_number(source, "startLine")?,
                line_number(source, "endLine")?
            );
            if target.is_some() {
                let proof = evidence
                    .get(ev.as_str())
                    .ok_or(PackError::MissingEvidence)?;
                if proof["filePath"] != path
                    || proof["sourceKind"] != source["sourceKind"]
                    || proof["startLine"] != source["startLine"]
                    || proof["endLine"] != source["endLine"]
                {
                    return Err(PackError::MissingEvidence);
                }
            }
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
    let target_path = target.and_then(|(id, _)| nodes[id]["filePath"].as_str());
    let mut reads=reads.into_iter().map(|(path,ids)|json!({"path":path,"priority":"high","reason":"Reached from the task through a recorded relationship","evidenceIds":ids})).collect::<Vec<_>>();
    if let Some(path) = target_path {
        let position = reads
            .iter()
            .position(|v| v["path"] == path)
            .ok_or(PackError::MissingEvidence)?;
        reads[..=position].rotate_right(1);
        reads[0]["reason"] = json!("The task names this function and source file.");
    }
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
    let mut warnings = vec![
        "Private static navigation. Call paths are bounded to five nodes and 25 paths. No claim has been promoted to authority.",
    ];
    if target.is_some() {
        warnings.push("Only observed declarations and relationships are shown. Missing links do not establish that no dependency or test exists.");
    }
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
        "warnings":warnings}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_target_ignores_prose_and_preserves_case() {
        for request in [
            "Review chargeTotal in ./src/a.ts in 2.0",
            "Vérifie « chargeTotal » dans « src/a.ts » pour HTTP/2.",
            "Check chargeTotal() in src/a.ts?",
        ] {
            assert!(matches!(
                request_target(request),
                Ok(Some(("chargeTotal", "src/a.ts")))
            ));
        }
        assert!(matches!(
            request_target("Fix read/write in invoice_total in v2.1"),
            Ok(None)
        ));
    }
    #[test]
    fn competing_or_unsafe_paths_are_not_silently_discarded() {
        for request in [
            "Check total in src/a.ts and schema.sql",
            "Check total in src/a.ts and GUIDE.MD",
            "Check total in src/a.ts and other.TS",
            "Check total in src/a.ts and (src/b.ts.)",
            "Check total in src/a.ts (not b.ts?)",
            "Check total in .. src/a.ts",
            "Check total in src/a.ts and b.ts:42",
            "Check total in src/a.ts and b.ts#L42",
            "Fix total in .",
            "Fix total in ../other",
            "Fix total in /absolute",
            "Review total in /billing.py",
            "Review total in ../billing.py",
            "Review total in a//billing.py",
            r"Review total in C:\repo\billing.py",
        ] {
            assert!(matches!(
                request_target(request),
                Err(PackError::UnsupportedTask)
            ));
        }
    }
    #[test]
    fn an_unrelated_word_cannot_supply_a_missing_target() {
        let facts =
            json!({"graph":{"nodes":[{"kind":"function","name":"after","filePath":"src/a.ts"}]}});
        let allowed = BTreeSet::from(["src/a.ts".into()]);
        let message = json!({"rawTask":"Check missing in src/a.ts after that"});
        assert!(matches!(
            build_targeted_context_pack(&facts, &message, "", &allowed, false),
            Err(PackError::UnsupportedTask)
        ));
        let message = json!({"rawTask":"Fix invoice_total"});
        assert!(matches!(
            build_targeted_context_pack(&facts, &message, "", &allowed, false),
            Err(PackError::UnsupportedTask)
        ));
    }
}
