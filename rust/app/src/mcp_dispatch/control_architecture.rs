use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use semctx_canonical::canonical_json;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::{Date, Month};

pub(crate) fn valid_target(arguments: &Value) -> bool {
    target(&arguments["target"]).is_some()
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    let target = target(&arguments["target"])?;
    let mut envelope = super::control_graph::report(root)?;
    envelope["kind"] = json!("architecture_comparison");
    if envelope["terminalStatus"] == "refused" {
        return Some(envelope);
    }
    let seal = &envelope["freshness"]["seal"];
    let graph = &envelope["payload"];
    if !graph["refinementRelations"].as_array()?.is_empty() {
        return None;
    }
    let mut elements = Vec::new();
    for node in graph["nodes"].as_array()? {
        if node["appliesAtLevel"].is_null() || node["category"].is_null() {
            continue;
        }
        let fingerprint = canonical_json(&json!({
            "category":node["category"],"epistemicStatus":node["epistemicStatus"],
            "label":node["label"],"level":node["appliesAtLevel"],
            "metadata":node.get("metadata").cloned().unwrap_or_else(|| json!({})),
            "sourceKind":node["sourceKind"],
        }))
        .ok()?;
        elements.push(json!({"id":node["id"],"level":node["appliesAtLevel"],
            "category":node["category"],"fingerprint":fingerprint}));
    }
    let current_ids: BTreeSet<_> = elements
        .iter()
        .filter_map(|element| element["id"].as_str())
        .collect();
    if graph["structuralEdges"].as_array()?.iter().any(|edge| {
        current_ids.contains(edge["from"].as_str().unwrap_or_default())
            && current_ids.contains(edge["to"].as_str().unwrap_or_default())
    }) {
        return None;
    }
    let hash = Sha256::digest(canonical_json(graph).ok()?.as_bytes());
    let current = json!({
        "id":format!("current:{hash:x}"),"commit":format!("git:{}",seal["indexedHeadCommit"].as_str()?),
        "capturedAt":seal["indexedAt"].as_str()?,"elements":elements,"relations":[],
    });
    let target_elements = target["elements"].as_array()?;
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    let mut invariants = Vec::new();
    for element in &elements {
        let id = element["id"].as_str()?;
        match target_elements.iter().find(|other| other["id"] == id) {
            Some(other) if other != element => {
                changed.push(json!({"id":id,"before":element,"after":other}));
                if invariant(element) || invariant(other) {
                    invariants.push(id);
                }
            }
            None => {
                removed.push(element);
                if invariant(element) {
                    invariants.push(id);
                }
            }
            _ => (),
        }
    }
    for element in target_elements {
        let id = element["id"].as_str()?;
        if !current_ids.contains(id) {
            added.push(element);
            if invariant(element) {
                invariants.push(id);
            }
        }
    }
    invariants.sort_by(|left, right| utf16(left, right));
    envelope["payload"] = json!({
        "schemaVersion":1,"current":current,"target":target,
        "delta":{"currentSnapshotId":current["id"],"targetSnapshotId":target["id"],
            "added":added,"removed":removed,"changed":changed,"addedRelations":target["relations"],
            "removedRelations":[],"changedRelations":[],"changedInvariantIds":invariants},
    });
    Some(envelope)
}

pub(super) fn target(value: &Value) -> Option<Value> {
    if value.as_object()?.len() != 5 {
        return None;
    }
    let id = nonempty(&value["id"])?;
    let commit = nonempty(&value["commit"])?;
    let captured_at = value["capturedAt"].as_str()?;
    timestamp(captured_at)?;
    let mut ids = BTreeSet::new();
    let mut elements = Vec::new();
    for element in value["elements"].as_array()? {
        if element.as_object()?.len() != 4 {
            return None;
        }
        let coordinate = coordinate(&element["id"])?;
        let level = element["level"].as_f64()?;
        let category = element["category"].as_str()?;
        let fingerprint = nonempty(&element["fingerprint"])?;
        if !ids.insert(coordinate)
            || level.fract() != 0.0
            || !(0.0..=6.0).contains(&level)
            || !matches!(
                category,
                "syntax"
                    | "code_entity"
                    | "module"
                    | "bounded_context"
                    | "capability"
                    | "invariant"
                    | "policy"
                    | "goal"
                    | "decision"
                    | "system"
                    | "strategy"
            )
        {
            return None;
        }
        elements.push((
            coordinate,
            json!({"id":coordinate,"level":level as u64,
            "category":category,"fingerprint":fingerprint}),
        ));
    }
    let mut keys = BTreeSet::new();
    let mut relations = Vec::new();
    for relation in value["relations"].as_array()? {
        if relation.as_object()?.len() != 4 {
            return None;
        }
        let from = coordinate(&relation["from"])?;
        let to = coordinate(&relation["to"])?;
        let kind = nonempty(&relation["relation"])?;
        let fingerprint = nonempty(&relation["fingerprint"])?;
        let key = format!("{from}\0{to}\0{kind}");
        if !ids.contains(from) || !ids.contains(to) || !keys.insert(key.clone()) {
            return None;
        }
        relations.push((
            key,
            json!({"from":from,"to":to,"relation":kind,"fingerprint":fingerprint}),
        ));
    }
    elements.sort_by(|left, right| utf16(left.0, right.0));
    relations.sort_by(|left, right| utf16(&left.0, &right.0));
    Some(json!({
        "id":id,"commit":commit,"capturedAt":captured_at,
        "elements":elements.into_iter().map(|(_, element)| element).collect::<Vec<_>>(),
        "relations":relations.into_iter().map(|(_, relation)| relation).collect::<Vec<_>>(),
    }))
}

fn timestamp(value: &str) -> Option<()> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})T(?:[01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9](?:\.[0-9]+)?Z$")
            .expect("valid timestamp format")
    });
    let parsed = pattern.captures(value)?;
    let year = parsed[1].parse().ok()?;
    let month = Month::try_from(parsed[2].parse::<u8>().ok()?).ok()?;
    let day = parsed[3].parse().ok()?;
    Date::from_calendar_date(year, month, day).ok().map(drop)
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn coordinate(value: &Value) -> Option<&str> {
    let id = value.as_str()?;
    let suffix = id
        .strip_prefix("repo:")
        .or_else(|| id.strip_prefix("semantic:"))?;
    (!suffix.is_empty() && !suffix.contains(['\n', '\r', '\u{2028}', '\u{2029}'])).then_some(id)
}

fn invariant(element: &Value) -> bool {
    element["level"] == 4 || matches!(element["category"].as_str(), Some("invariant" | "policy"))
}

fn utf16(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}
