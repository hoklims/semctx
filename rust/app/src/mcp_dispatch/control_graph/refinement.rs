use semantic_dsl_native::parse_semantic_source;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

use crate::index_repository::status::{GraphInputs, observe_graph};
use crate::semantic_slice::source_tree;
use crate::semantic_slice::verify::require_committed_source;

pub(super) fn verify_and_project(
    root: &Path,
    status: &Value,
    inputs: &GraphInputs,
) -> Option<Value> {
    if status["verdict"] != "FRESH" {
        return None;
    }
    let head = status["freshnessSeal"]["headAtCapture"].as_str()?;
    let indexed_head = status["freshnessSeal"]["indexedHeadCommit"].as_str()?;
    if head != indexed_head
        || !(40..=64).contains(&head.len())
        || !head
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        return None;
    }
    if !has_non_sql_repository_node(&inputs.facts) {
        return None;
    }

    let [relation] = inputs.model["refinementRelations"].as_array()?.as_slice() else {
        return None;
    };
    let (expected_relation, high_goal, low_goal, locator, expected_digest) =
        validate_relation(relation, inputs.model["nodes"].as_array()?)?;

    let proof = source_tree::read_root_artifact(root, locator)?;
    if format!("{:x}", Sha256::digest(proof.as_bytes())) != expected_digest {
        return None;
    }
    require_committed_source(root, head, locator, &proof)?;

    let tree = source_tree::capture(root).ok()?;
    let mut declaration_files = BTreeSet::new();
    for goal in [high_goal, low_goal] {
        let refs = goal["sourceRefs"].as_array()?;
        if refs.is_empty() {
            return None;
        }
        for reference in refs {
            declaration_files.insert(reference["file"].as_str()?.to_owned());
        }
    }
    let mut parsed_relations = Vec::new();
    for (file, source) in &tree.versioned {
        let parsed = parse_semantic_source(source, file);
        let relations = parsed["model"]["refinementRelations"].as_array()?;
        if !relations.is_empty() {
            declaration_files.insert(file.clone());
            parsed_relations.extend(relations.iter().cloned());
        }
    }
    if parsed_relations != [expected_relation.clone()] {
        return None;
    }
    for file in &declaration_files {
        let (_, source) = tree.versioned.iter().find(|(path, _)| path == file)?;
        require_committed_source(root, head, file, source)?;
    }

    let mut graph = super::general::project(&inputs.facts, &inputs.model)?;
    graph["verifiedEvidenceDigests"] = json!([format!("sha256:{expected_digest}")]);
    graph["refinementRelations"] = json!([expected_relation]);

    let (after_status, after_inputs) = observe_graph(root).ok()?;
    let after_inputs = after_inputs?;
    if after_status != *status
        || after_inputs.facts != inputs.facts
        || after_inputs.model != inputs.model
        || after_inputs.attestation_set_hash != inputs.attestation_set_hash
        || source_tree::capture(root).ok().as_ref() != Some(&tree)
        || source_tree::read_root_artifact(root, locator).as_ref() != Some(&proof)
    {
        return None;
    }
    require_committed_source(root, head, locator, &proof)?;
    for file in &declaration_files {
        let (_, source) = tree.versioned.iter().find(|(path, _)| path == file)?;
        require_committed_source(root, head, file, source)?;
    }
    Some(graph)
}

fn has_non_sql_repository_node(facts: &Value) -> bool {
    let Some(nodes) = facts["graph"]["nodes"].as_array() else {
        return false;
    };
    nodes.iter().any(|node| {
        if node["kind"].as_str() == Some("migration") {
            return false;
        }
        let direct = node["filePath"]
            .as_str()
            .is_some_and(|path| !path.is_empty() && !path.to_ascii_lowercase().ends_with(".sql"));
        let evidenced = node["evidence"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item["filePath"].as_str().is_some_and(|path| {
                    !path.is_empty() && !path.to_ascii_lowercase().ends_with(".sql")
                })
            })
        });
        direct || evidenced
    })
}

fn validate_relation<'a>(
    relation: &'a Value,
    nodes: &'a [Value],
) -> Option<(Value, &'a Value, &'a Value, &'a str, &'a str)> {
    let id = relation["id"].as_str()?;
    let source_id = relation["source"]["nodeId"].as_str()?;
    let target_id = relation["target"]["nodeId"].as_str()?;
    if !identifier(id) || !identifier(source_id) || !identifier(target_id) || source_id == target_id
    {
        return None;
    }
    let [evidence] = relation["evidenceRefs"].as_array()?.as_slice() else {
        return None;
    };
    let locator = evidence["locator"].as_str()?;
    let digest = evidence["digest"]["value"].as_str()?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let expected = json!({
        "schemaVersion": 1,
        "id": id,
        "kind": "decomposes_to",
        "source": {"plane": "B", "kind": "semantic_node", "nodeId": source_id},
        "target": {"plane": "B", "kind": "semantic_node", "nodeId": target_id},
        "epistemicStatus": "human_declared",
        "provenance": "author",
        "evidenceRefs": [{
            "schemaVersion": 1,
            "kind": "document_span",
            "locator": locator,
            "digest": {"algorithm": "sha256", "value": digest},
        }],
    });
    if *relation != expected {
        return None;
    }
    let high = nodes
        .iter()
        .find(|node| node["id"] == source_id && node["kind"] == "goal")?;
    let low = nodes
        .iter()
        .find(|node| node["id"] == target_id && node["kind"] == "goal")?;
    let high_level = high["appliesAtLevel"].as_u64()?;
    let low_level = low["appliesAtLevel"].as_u64()?;
    if !(1..=6).contains(&low_level)
        || !(1..=6).contains(&high_level)
        || high_level != low_level.checked_add(1)?
    {
        return None;
    }
    Some((expected, high, low, locator, digest))
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
}
