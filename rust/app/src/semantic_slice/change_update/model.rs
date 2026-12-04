use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

pub(super) struct Input<'a> {
    pub(super) id: &'a str,
    pub(super) patch: Patch,
    pub(super) provenance: &'a str,
    pub(super) change: Option<Value>,
    pub(super) nodes: &'a BTreeMap<String, Value>,
}

#[derive(Default)]
pub(super) struct Patch {
    pub(super) statement: Option<String>,
    pub(super) lifecycle: Option<String>,
    pub(super) add_serves: Vec<String>,
    pub(super) add_preserves: Vec<String>,
    pub(super) add_requires: Vec<String>,
    pub(super) add_unknowns: Vec<String>,
    pub(super) resolve_unknowns: Vec<String>,
    pub(super) add_links: Vec<String>,
    pub(super) add_tags: Vec<String>,
}

#[derive(Debug)]
pub enum Refusal {
    InvalidLifecycle(String),
    MissingChange(String),
    VerifiedLifecycle,
    UnknownProof(String),
    UnsupportedModel,
}

pub struct Prepared {
    pub contract: Value,
    pub source: String,
}

pub fn prepare(input: Input<'_>) -> Result<Prepared, Refusal> {
    let patch = input.patch;
    if let Some(lifecycle) = &patch.lifecycle
        && !matches!(
            lifecycle.as_str(),
            "draft" | "active" | "verified" | "partial" | "blocked" | "stale" | "superseded"
        )
    {
        return Err(Refusal::InvalidLifecycle(lifecycle.clone()));
    }
    let mut contract = input
        .change
        .ok_or_else(|| Refusal::MissingChange(input.id.to_owned()))?;
    if text(&contract, "id")? != input.id {
        return Err(Refusal::UnsupportedModel);
    }
    if patch.lifecycle.as_deref() == Some("verified") {
        return Err(Refusal::VerifiedLifecycle);
    }
    prove_unknowns(input.nodes, &patch.resolve_unknowns)?;
    if let Some(statement) = patch.statement {
        contract["statement"] = json!(statement);
    }
    if let Some(lifecycle) = patch.lifecycle {
        contract["lifecycle"] = json!(lifecycle);
    }
    contract["provenance"] = json!(input.provenance);

    for (field, additions, removals) in [
        ("serves", patch.add_serves.as_slice(), &[][..]),
        ("preserves", patch.add_preserves.as_slice(), &[][..]),
        ("requiresEvidence", patch.add_requires.as_slice(), &[][..]),
        (
            "openUnknowns",
            patch.add_unknowns.as_slice(),
            patch.resolve_unknowns.as_slice(),
        ),
        ("tags", patch.add_tags.as_slice(), &[][..]),
    ] {
        let mut seen = BTreeSet::new();
        let values = strings(&contract, field)?
            .into_iter()
            .chain(
                additions
                    .iter()
                    .map(|value| trim(value))
                    .filter(|value| !value.is_empty()),
            )
            .filter(|value| !removals.iter().any(|removed| removed == value) && seen.insert(*value))
            .collect::<Vec<_>>();
        contract[field] = json!(values);
    }
    contract["repositoryLinks"] = json!(merge_links(&contract, &patch.add_links)?);
    let source = super::super::format_cli::canonical_change_source(&contract);
    Ok(Prepared { contract, source })
}

fn prove_unknowns(by_id: &BTreeMap<String, Value>, requests: &[String]) -> Result<(), Refusal> {
    for id in requests
        .iter()
        .map(|value| trim(value))
        .filter(|value| !value.is_empty())
    {
        let proven = by_id.get(id).is_some_and(|node| {
            node["kind"] == "unknown"
                && node["relations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|relation| relation["kind"] == "proved_by")
                    .filter_map(|relation| by_id.get(relation["to"].as_str()?))
                    .any(proved_status)
        });
        if !proven {
            return Err(Refusal::UnknownProof(id.to_owned()));
        }
    }
    Ok(())
}

fn proved_status(evidence: &Value) -> bool {
    evidence["kind"] == "evidence"
        && matches!(
            evidence["status"].as_str(),
            Some("tested" | "statically_verified" | "runtime_verified")
        )
}

fn merge_links(contract: &Value, additions: &[String]) -> Result<Vec<Value>, Refusal> {
    let mut links = Vec::new();
    let mut positions = BTreeMap::new();
    let incumbents = contract["repositoryLinks"]
        .as_array()
        .ok_or(Refusal::UnsupportedModel)?;
    for link in incumbents.iter().cloned().chain(
        additions
            .iter()
            .map(|value| super::super::repository_link("link", trim(value))),
    ) {
        let identity = (
            text(&link, "kind")?.to_owned(),
            text(&link, "ref")?.to_owned(),
        );
        let index = *positions.entry(identity).or_insert(links.len());
        if index == links.len() {
            links.push(link);
        } else {
            links[index] = link;
        }
    }
    Ok(links)
}

pub(super) fn trim(value: &str) -> &str {
    value.trim_matches(|character| {
        matches!(character,
        '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
        '\u{205f}' | '\u{3000}' | '\u{feff}')
    })
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Refusal> {
    value[key].as_str().ok_or(Refusal::UnsupportedModel)
}

fn strings<'a>(value: &'a Value, key: &str) -> Result<Vec<&'a str>, Refusal> {
    value[key]
        .as_array()
        .ok_or(Refusal::UnsupportedModel)?
        .iter()
        .map(|value| value.as_str().ok_or(Refusal::UnsupportedModel))
        .collect()
}
