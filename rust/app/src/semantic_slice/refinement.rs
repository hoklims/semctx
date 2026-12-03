use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    scanned_blocks, source_tree,
    trace::leveled_goal,
    verify::{AuthoredSqlBinding, require_committed_source},
};

pub(crate) struct Observation {
    pub(crate) relation: Value,
    pub(crate) goals: Vec<Value>,
    pub(crate) rows: Value,
    pub(crate) high_level: u64,
    pub(crate) low_level: u64,
    pub(crate) seal: Value,
    pub(crate) stale: bool,
}

pub(crate) fn observe(root: &Path) -> Option<Observation> {
    let inputs = source_tree::capture(root).ok()?;
    if inputs.active.is_some() {
        return None;
    }
    let mut matched = None;
    for (name, source) in &inputs.versioned {
        let lines: Vec<_> = source.split('\n').collect();
        if let Some(start) = lines.iter().position(|line| line.starts_with("relation ")) {
            if matched.is_some() {
                return None;
            }
            let end = start.checked_add(6)?;
            let relation = canonical_relation(lines.get(start..end)?)?;
            let document = lines[..start]
                .iter()
                .copied()
                .chain(std::iter::repeat_n("", 6))
                .chain(lines[end..].iter().copied())
                .collect::<Vec<_>>()
                .join("\n");
            let mut goals = scanned_blocks(name, &document)?
                .into_iter()
                .map(|mut block| {
                    (block["kind"] == "goal").then_some(())?;
                    leveled_goal(&mut block, name)
                })
                .collect::<Option<Vec<_>>>()?;
            goals.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
            let [first, second] = goals.as_slice() else {
                return None;
            };
            let (high, low) = [first, second]
                .into_iter()
                .find(|goal| goal["id"] == relation["source"]["nodeId"])
                .zip(
                    [first, second]
                        .into_iter()
                        .find(|goal| goal["id"] == relation["target"]["nodeId"]),
                )?;
            let high_level = high["appliesAtLevel"].as_u64()?;
            let low_level = low["appliesAtLevel"].as_u64()?;
            if high_level != low_level + 1 {
                return None;
            }
            matched = Some((relation, goals, high_level, low_level));
        } else if !scanned_blocks(name, source)?.is_empty() {
            return None;
        }
    }
    let (relation, goals, high_level, low_level) = matched?;
    let reference = &relation["evidenceRefs"][0];
    let locator = reference["locator"].as_str()?;
    let proof = source_tree::read_root_artifact(root, locator)?;
    if format!("{:x}", Sha256::digest(proof.as_bytes())) != reference["digest"]["value"] {
        return None;
    }
    let model = json!({"nodes":goals,"changes":[],"refinementRelations":[relation]});
    let binding = AuthoredSqlBinding::read_for_query(root, &inputs, &model)?;
    require_committed_source(root, binding.head()?, locator, &proof)?;
    if !binding.still_matches(root)
        || source_tree::capture(root).ok().as_ref() != Some(&inputs)
        || source_tree::read_root_artifact(root, locator).as_ref() != Some(&proof)
    {
        return None;
    }
    let stale = binding
        .stale_status()
        .map(|status| status["freshnessSeal"].clone());
    let (rows, seal) = binding.into_facts();
    let is_stale = stale.is_some();
    let seal = stale.unwrap_or(seal);
    Some(Observation {
        relation,
        goals,
        rows,
        high_level,
        low_level,
        seal,
        stale: is_stale,
    })
}

fn canonical_relation(lines: &[&str]) -> Option<Value> {
    let [header, target, epistemic, provenance, reference, "end"] = lines else {
        return None;
    };
    if *epistemic != "epistemicStatus human_declared" || *provenance != "provenance author" {
        return None;
    }
    let header = header.split(' ').collect::<Vec<_>>();
    let [
        "relation",
        id,
        "decomposes_to",
        "source",
        "semantic",
        source,
    ] = header.as_slice()
    else {
        return None;
    };
    let target = target.strip_prefix("target semantic ")?;
    if !identifier(id) || !identifier(source) || !identifier(target) || *source == target {
        return None;
    }
    let reference = reference.split(' ').collect::<Vec<_>>();
    let ["evidenceRef", "document_span", locator, digest] = reference.as_slice() else {
        return None;
    };
    let digest = digest.strip_prefix("sha256:")?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    Some(json!({
        "schemaVersion":1, "id":id, "kind":"decomposes_to",
        "source":{"plane":"B","kind":"semantic_node","nodeId":source},
        "target":{"plane":"B","kind":"semantic_node","nodeId":target},
        "epistemicStatus":"human_declared","provenance":"author",
        "evidenceRefs":[{"schemaVersion":1,"kind":"document_span","locator":locator,
            "digest":{"algorithm":"sha256","value":digest}}],
    }))
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
}
