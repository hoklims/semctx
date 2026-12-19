use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use semctx_canonical::canonical_json;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::{Date, Month};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Utf16Key(String);

impl Ord for Utf16Key {
    fn cmp(&self, other: &Self) -> Ordering {
        utf16(&self.0, &other.0)
    }
}

impl PartialOrd for Utf16Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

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
    let hash = Sha256::digest(canonical_json(graph).ok()?.as_bytes());
    let current = snapshot_from_graph(
        graph,
        &format!("current:{hash:x}"),
        &format!("git:{}", seal["indexedHeadCommit"].as_str()?),
        seal["indexedAt"].as_str()?,
    )?;
    let delta = compare_snapshots(&current, &target)?;
    envelope["payload"] = json!({
        "schemaVersion": 1,
        "current": current,
        "target": target,
        "delta": delta,
    });
    Some(envelope)
}

pub(super) fn snapshot_from_graph(
    graph: &Value,
    id: &str,
    commit: &str,
    captured_at: &str,
) -> Option<Value> {
    let mut elements = Vec::new();
    for node in graph["nodes"].as_array()? {
        if node["appliesAtLevel"].is_null() || node["category"].is_null() {
            continue;
        }
        let node_id = node["id"].as_str()?;
        if node_id.starts_with("sha256:") {
            continue;
        }
        let fingerprint = canonical_json(&json!({
            "category": node["category"],
            "epistemicStatus": node["epistemicStatus"],
            "label": node["label"],
            "level": node["appliesAtLevel"],
            "metadata": node.get("metadata").cloned().unwrap_or_else(|| json!({})),
            "sourceKind": node["sourceKind"],
        }))
        .ok()?;
        elements.push((
            node_id.to_owned(),
            json!({
                "id": node_id,
                "level": node["appliesAtLevel"],
                "category": node["category"],
                "fingerprint": fingerprint,
            }),
        ));
    }
    elements.sort_by(|left, right| utf16(&left.0, &right.0));
    let retained_ids: BTreeSet<&str> = elements.iter().map(|(id, _)| id.as_str()).collect();

    let mut relations = Vec::new();
    for edge in graph["structuralEdges"].as_array()? {
        let from = edge["from"].as_str()?;
        let to = edge["to"].as_str()?;
        if !retained_ids.contains(from) || !retained_ids.contains(to) {
            continue;
        }
        let relation = edge["relation"].as_str()?;
        let mut evidence_refs = edge["evidenceRefs"]
            .as_array()?
            .iter()
            .map(|item| item.as_str().map(ToOwned::to_owned))
            .collect::<Option<Vec<_>>>()?;
        evidence_refs.sort_by(|left, right| utf16(left, right));
        let source_relation = edge
            .get("sourceRelation")
            .and_then(Value::as_str)
            .unwrap_or("");
        let fingerprint = canonical_json(&json!({
            "evidenceRefs": evidence_refs,
            "sourceRelation": source_relation,
        }))
        .ok()?;
        let key = relation_key(from, to, relation);
        relations.push((
            key,
            json!({
                "from": from,
                "to": to,
                "relation": relation,
                "fingerprint": fingerprint,
            }),
        ));
    }
    for rel in graph["refinementRelations"].as_array()? {
        if rel["source"]["plane"] != "B" || rel["target"]["plane"] != "B" {
            continue;
        }
        let from = format!("semantic:{}", rel["source"]["nodeId"].as_str()?);
        let to = format!("semantic:{}", rel["target"]["nodeId"].as_str()?);
        if !retained_ids.contains(from.as_str()) || !retained_ids.contains(to.as_str()) {
            continue;
        }
        let kind = rel["kind"].as_str()?;
        let fingerprint = canonical_json(&json!({
            "epistemicStatus": rel["epistemicStatus"],
            "evidenceRefs": rel["evidenceRefs"],
            "provenance": rel["provenance"],
        }))
        .ok()?;
        let key = relation_key(&from, &to, kind);
        relations.push((
            key,
            json!({
                "from": from,
                "to": to,
                "relation": kind,
                "fingerprint": fingerprint,
            }),
        ));
    }
    relations.sort_by(|left, right| utf16(&left.0, &right.0));
    Some(json!({
        "id": id,
        "commit": commit,
        "capturedAt": captured_at,
        "elements": elements.into_iter().map(|(_, element)| element).collect::<Vec<_>>(),
        "relations": relations.into_iter().map(|(_, relation)| relation).collect::<Vec<_>>(),
    }))
}

pub(super) fn compare_snapshots(current: &Value, target: &Value) -> Option<Value> {
    let mut current_elements = BTreeMap::new();
    for element in current["elements"].as_array()? {
        let id = element["id"].as_str()?;
        current_elements.insert(Utf16Key(id.to_owned()), element.clone());
    }
    let mut target_elements = BTreeMap::new();
    for element in target["elements"].as_array()? {
        let id = element["id"].as_str()?;
        target_elements.insert(Utf16Key(id.to_owned()), element.clone());
    }
    let mut current_relations = BTreeMap::new();
    for relation in current["relations"].as_array()? {
        let key = relation_value_key(relation)?;
        current_relations.insert(Utf16Key(key), relation.clone());
    }
    let mut target_relations = BTreeMap::new();
    for relation in target["relations"].as_array()? {
        let key = relation_value_key(relation)?;
        target_relations.insert(Utf16Key(key), relation.clone());
    }

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    let mut invariants = BTreeSet::new();

    for (key, element) in &target_elements {
        if !current_elements.contains_key(key) {
            if invariant(element) {
                invariants.insert(key.clone());
            }
            added.push(element.clone());
        }
    }
    for (key, element) in &current_elements {
        match target_elements.get(key) {
            Some(other) => {
                if canonical_json(element).ok()? != canonical_json(other).ok()? {
                    if invariant(element) || invariant(other) {
                        invariants.insert(key.clone());
                    }
                    changed.push(json!({
                        "id": key.0,
                        "before": element,
                        "after": other,
                    }));
                }
            }
            None => {
                if invariant(element) {
                    invariants.insert(key.clone());
                }
                removed.push(element.clone());
            }
        }
    }

    let mut added_relations = Vec::new();
    let mut removed_relations = Vec::new();
    let mut changed_relations = Vec::new();
    for (key, relation) in &target_relations {
        if !current_relations.contains_key(key) {
            added_relations.push(relation.clone());
        }
    }
    for (key, relation) in &current_relations {
        match target_relations.get(key) {
            Some(other) => {
                if canonical_json(relation).ok()? != canonical_json(other).ok()? {
                    changed_relations.push(json!({
                        "key": key.0,
                        "before": relation,
                        "after": other,
                    }));
                }
            }
            None => removed_relations.push(relation.clone()),
        }
    }

    Some(json!({
        "currentSnapshotId": current["id"],
        "targetSnapshotId": target["id"],
        "added": added,
        "removed": removed,
        "changed": changed,
        "addedRelations": added_relations,
        "removedRelations": removed_relations,
        "changedRelations": changed_relations,
        "changedInvariantIds": invariants.into_iter().map(|key| key.0).collect::<Vec<_>>(),
    }))
}

pub(super) fn deltas_equal(left: &Value, right: &Value) -> Option<bool> {
    let left_norm = normalize_delta(left)?;
    let right_norm = normalize_delta(right)?;
    Some(canonical_json(&left_norm).ok()? == canonical_json(&right_norm).ok()?)
}

fn normalize_delta(delta: &Value) -> Option<Value> {
    let sort_by_id = |items: &[Value]| -> Option<Vec<Value>> {
        let mut keyed = items
            .iter()
            .map(|item| Some((item["id"].as_str()?.to_owned(), item.clone())))
            .collect::<Option<Vec<_>>>()?;
        keyed.sort_by(|left, right| utf16(&left.0, &right.0));
        Some(keyed.into_iter().map(|(_, item)| item).collect())
    };
    let sort_relations = |items: &[Value]| -> Option<Vec<Value>> {
        let mut keyed = items
            .iter()
            .map(|item| Some((relation_value_key(item)?, item.clone())))
            .collect::<Option<Vec<_>>>()?;
        keyed.sort_by(|left, right| utf16(&left.0, &right.0));
        Some(keyed.into_iter().map(|(_, item)| item).collect())
    };
    let mut changed_relations = delta["changedRelations"]
        .as_array()?
        .iter()
        .map(|item| Some((item["key"].as_str()?.to_owned(), item.clone())))
        .collect::<Option<Vec<_>>>()?;
    changed_relations.sort_by(|left, right| utf16(&left.0, &right.0));
    let invariants: BTreeSet<Utf16Key> = delta["changedInvariantIds"]
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(|id| Utf16Key(id.to_owned())))
        .collect::<Option<_>>()?;
    Some(json!({
        "currentSnapshotId": delta["currentSnapshotId"],
        "targetSnapshotId": delta["targetSnapshotId"],
        "added": sort_by_id(delta["added"].as_array()?)?,
        "removed": sort_by_id(delta["removed"].as_array()?)?,
        "changed": sort_by_id(delta["changed"].as_array()?)?,
        "addedRelations": sort_relations(delta["addedRelations"].as_array()?)?,
        "removedRelations": sort_relations(delta["removedRelations"].as_array()?)?,
        "changedRelations": changed_relations.into_iter().map(|(_, item)| item).collect::<Vec<_>>(),
        "changedInvariantIds": invariants.into_iter().map(|key| key.0).collect::<Vec<_>>(),
    }))
}

pub(super) fn validate_delta(value: &Value) -> Option<Value> {
    if value.as_object()?.len() != 9 {
        return None;
    }
    let current_snapshot_id = nonempty(&value["currentSnapshotId"])?;
    let target_snapshot_id = nonempty(&value["targetSnapshotId"])?;

    let mut element_ids = BTreeSet::new();
    let mut added = Vec::new();
    for item in value["added"].as_array()? {
        let (id, normalized) = validate_element(item)?;
        if !element_ids.insert(id) {
            return None;
        }
        added.push(normalized);
    }
    let mut removed = Vec::new();
    for item in value["removed"].as_array()? {
        let (id, normalized) = validate_element(item)?;
        if !element_ids.insert(id) {
            return None;
        }
        removed.push(normalized);
    }
    let mut changed = Vec::new();
    for item in value["changed"].as_array()? {
        if item.as_object()?.len() != 3 {
            return None;
        }
        let id = coordinate(&item["id"])?;
        let (before_id, before) = validate_element(&item["before"])?;
        let (after_id, after) = validate_element(&item["after"])?;
        if id != before_id || id != after_id || !element_ids.insert(id) {
            return None;
        }
        changed.push(json!({
            "id": id,
            "before": before,
            "after": after,
        }));
    }

    let mut relation_keys = BTreeSet::new();
    let mut added_relations = Vec::new();
    for item in value["addedRelations"].as_array()? {
        let (key, normalized) = validate_relation(item)?;
        if !relation_keys.insert(key) {
            return None;
        }
        added_relations.push(normalized);
    }
    let mut removed_relations = Vec::new();
    for item in value["removedRelations"].as_array()? {
        let (key, normalized) = validate_relation(item)?;
        if !relation_keys.insert(key) {
            return None;
        }
        removed_relations.push(normalized);
    }
    let mut changed_relations = Vec::new();
    for item in value["changedRelations"].as_array()? {
        if item.as_object()?.len() != 3 {
            return None;
        }
        let key = nonempty(&item["key"])?;
        let (before_key, before) = validate_relation(&item["before"])?;
        let (after_key, after) = validate_relation(&item["after"])?;
        if key != before_key || key != after_key || !relation_keys.insert(key.to_owned()) {
            return None;
        }
        changed_relations.push(json!({
            "key": key,
            "before": before,
            "after": after,
        }));
    }

    let mut invariant_ids = BTreeSet::new();
    let mut changed_invariant_ids = Vec::new();
    for item in value["changedInvariantIds"].as_array()? {
        let id = coordinate(item)?;
        if !invariant_ids.insert(id) {
            return None;
        }
        changed_invariant_ids.push(json!(id));
    }

    Some(json!({
        "currentSnapshotId": current_snapshot_id,
        "targetSnapshotId": target_snapshot_id,
        "added": added,
        "removed": removed,
        "changed": changed,
        "addedRelations": added_relations,
        "removedRelations": removed_relations,
        "changedRelations": changed_relations,
        "changedInvariantIds": changed_invariant_ids,
    }))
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
        let (coordinate, normalized) = validate_element(element)?;
        if !ids.insert(coordinate) {
            return None;
        }
        elements.push((coordinate, normalized));
    }
    let mut keys = BTreeSet::new();
    let mut relations = Vec::new();
    for relation in value["relations"].as_array()? {
        let (key, normalized) = validate_relation(relation)?;
        let from = normalized["from"].as_str()?;
        let to = normalized["to"].as_str()?;
        if !ids.contains(from) || !ids.contains(to) || !keys.insert(key.clone()) {
            return None;
        }
        relations.push((key, normalized));
    }
    elements.sort_by(|left, right| utf16(left.0, right.0));
    relations.sort_by(|left, right| utf16(&left.0, &right.0));
    Some(json!({
        "id": id,
        "commit": commit,
        "capturedAt": captured_at,
        "elements": elements.into_iter().map(|(_, element)| element).collect::<Vec<_>>(),
        "relations": relations.into_iter().map(|(_, relation)| relation).collect::<Vec<_>>(),
    }))
}

fn validate_element(element: &Value) -> Option<(&str, Value)> {
    if element.as_object()?.len() != 4 {
        return None;
    }
    let coordinate = coordinate(&element["id"])?;
    let level = element["level"].as_f64()?;
    let category = element["category"].as_str()?;
    let fingerprint = nonempty(&element["fingerprint"])?;
    if level.fract() != 0.0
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
    Some((
        coordinate,
        json!({
            "id": coordinate,
            "level": level as u64,
            "category": category,
            "fingerprint": fingerprint,
        }),
    ))
}

fn validate_relation(relation: &Value) -> Option<(String, Value)> {
    if relation.as_object()?.len() != 4 {
        return None;
    }
    let from = coordinate(&relation["from"])?;
    let to = coordinate(&relation["to"])?;
    let kind = nonempty(&relation["relation"])?;
    let fingerprint = nonempty(&relation["fingerprint"])?;
    let key = relation_key(from, to, kind);
    Some((
        key,
        json!({
            "from": from,
            "to": to,
            "relation": kind,
            "fingerprint": fingerprint,
        }),
    ))
}

fn relation_key(from: &str, to: &str, relation: &str) -> String {
    format!("{from}\0{to}\0{relation}")
}

fn relation_value_key(relation: &Value) -> Option<String> {
    Some(relation_key(
        relation["from"].as_str()?,
        relation["to"].as_str()?,
        relation["relation"].as_str()?,
    ))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_from_graph_extracts_structural_and_plane_b_refinement_relations() {
        let graph = json!({
            "schemaVersion": 2,
            "nodes": [
                {
                    "id": "semantic:goal.keep",
                    "appliesAtLevel": 5,
                    "category": "goal",
                    "epistemicStatus": "human_declared",
                    "label": "Keep account balances valid",
                    "sourceKind": "goal"
                },
                {
                    "id": "semantic:invariant.positive",
                    "appliesAtLevel": 4,
                    "category": "invariant",
                    "epistemicStatus": "test_observed",
                    "label": "Balances stay non-negative",
                    "sourceKind": "invariant"
                },
                {
                    "id": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                    "appliesAtLevel": 0,
                    "category": "syntax",
                    "epistemicStatus": "statically_observed",
                    "label": "hunk",
                    "sourceKind": "observed_diff_hunk"
                },
                {
                    "id": "repo:unmapped",
                    "appliesAtLevel": null,
                    "category": null,
                    "epistemicStatus": "statically_observed",
                    "label": "unmapped",
                    "sourceKind": "file"
                }
            ],
            "structuralEdges": [
                {
                    "from": "semantic:invariant.positive",
                    "to": "semantic:goal.keep",
                    "relation": "supports",
                    "sourceRelation": "serves",
                    "evidenceRefs": ["b.sem:2", "a.sem:1"]
                }
            ],
            "refinementRelations": [
                {
                    "id": "ref:1",
                    "kind": "refines",
                    "source": { "plane": "B", "nodeId": "invariant.positive" },
                    "target": { "plane": "B", "nodeId": "goal.keep" },
                    "epistemicStatus": "test_observed",
                    "evidenceRefs": ["ev:1"],
                    "provenance": "author"
                },
                {
                    "id": "ref:cross-plane",
                    "kind": "implements",
                    "source": { "plane": "A", "nodeId": "unmapped" },
                    "target": { "plane": "B", "nodeId": "goal.keep" },
                    "epistemicStatus": "statically_observed",
                    "evidenceRefs": [],
                    "provenance": "derived"
                }
            ]
        });

        let snap = snapshot_from_graph(&graph, "current:1", "git:abc", "2026-07-23T12:00:00.000Z")
            .unwrap();
        assert_eq!(snap["elements"].as_array().unwrap().len(), 2);
        assert_eq!(snap["relations"].as_array().unwrap().len(), 2);
        let rel_kinds: Vec<&str> = snap["relations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["relation"].as_str().unwrap())
            .collect();
        assert_eq!(rel_kinds, vec!["refines", "supports"]);
    }

    #[test]
    fn compare_snapshots_and_delta_validation_cover_relations_and_invariants() {
        let current = json!({
            "id": "current:1",
            "commit": "git:1",
            "capturedAt": "2026-07-23T12:00:00.000Z",
            "elements": [
                { "id": "semantic:cap.a", "level": 3, "category": "capability", "fingerprint": "v1" },
                { "id": "semantic:inv.old", "level": 4, "category": "invariant", "fingerprint": "i1" }
            ],
            "relations": [
                { "from": "semantic:cap.a", "to": "semantic:inv.old", "relation": "preserves", "fingerprint": "r1" }
            ]
        });
        let target = json!({
            "id": "target:2",
            "commit": "git:2",
            "capturedAt": "2026-07-23T12:00:00.000Z",
            "elements": [
                { "id": "semantic:cap.a", "level": 3, "category": "capability", "fingerprint": "v2" },
                { "id": "semantic:inv.new", "level": 4, "category": "invariant", "fingerprint": "i2" }
            ],
            "relations": [
                { "from": "semantic:cap.a", "to": "semantic:inv.new", "relation": "preserves", "fingerprint": "r2" }
            ]
        });

        let delta = compare_snapshots(&current, &target).unwrap();
        assert_eq!(delta["added"].as_array().unwrap().len(), 1);
        assert_eq!(delta["removed"].as_array().unwrap().len(), 1);
        assert_eq!(delta["changed"].as_array().unwrap().len(), 1);
        assert_eq!(delta["addedRelations"].as_array().unwrap().len(), 1);
        assert_eq!(delta["removedRelations"].as_array().unwrap().len(), 1);
        assert_eq!(
            delta["changedInvariantIds"],
            json!(["semantic:inv.new", "semantic:inv.old"])
        );

        let validated = validate_delta(&delta).unwrap();
        assert_eq!(deltas_equal(&delta, &validated), Some(true));

        let mut reordered = validated.clone();
        reordered["changedInvariantIds"] = json!(["semantic:inv.old", "semantic:inv.new"]);
        assert_eq!(deltas_equal(&delta, &reordered), Some(true));

        let mut duplicate_partition = validated.clone();
        duplicate_partition["removed"]
            .as_array_mut()
            .unwrap()
            .push(delta["added"][0].clone());
        assert!(validate_delta(&duplicate_partition).is_none());
    }
}
