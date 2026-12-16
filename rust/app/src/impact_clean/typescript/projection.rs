//! Projection of a bound declaration onto the incoming module imports.
//! The possible tier does not imply a call, test coverage or protection.
use super::declarations::Change;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn modules(graph: &Value) -> Option<BTreeSet<&str>> {
    graph["nodes"]
        .as_array()?
        .iter()
        .filter(|node| matches!(node["kind"].as_str(), Some("module" | "test")))
        .map(|node| node["filePath"].as_str())
        .collect()
}

pub(super) fn apply(report: &mut Value, graph: &Value, change: &Change) -> Option<()> {
    let path = &change.path;
    let mut nodes = BTreeMap::new();
    let mut owner = None;
    let mut declaration = None;
    for node in graph["nodes"].as_array()? {
        let id = node["id"].as_str()?;
        if nodes.insert(id, node).is_some() {
            return None;
        }
        match node["kind"].as_str()? {
            "repository" | "module" | "interface" | "type" | "function" | "class" | "enum"
            | "test" => (),
            _ => return None,
        }
        if node["filePath"] != *path {
            continue;
        }
        match node["kind"].as_str()? {
            "module" if owner.is_none() => owner = Some(id),
            kind if kind == change.kind
                && node["name"] == change.name
                && node["exported"] == true
                && declaration.is_none() =>
            {
                let [span] = node["evidence"].as_array()?.as_slice() else {
                    return None;
                };
                if span["filePath"] != *path
                    || span["startLine"] != change.first
                    || span["endLine"] != change.last
                    || span["sourceKind"] != "code"
                {
                    return None;
                }
                declaration = Some(id);
            }
            _ => return None,
        }
    }
    let id = declaration?;
    let owner = owner?;
    let mut declared = false;
    let mut importers = BTreeMap::new();
    for edge in graph["edges"].as_array()? {
        let from = edge["from"].as_str()?;
        let to = edge["to"].as_str()?;
        if from != owner && to != owner && from != id && to != id {
            continue;
        }
        match edge["kind"].as_str()? {
            "belongs_to" if from == owner && nodes.get(to)?["kind"] == "repository" => (),
            "declares" if from == owner && to == id && !declared => declared = true,
            "imports" if to == owner && from != owner => {
                if importers.insert(from, edge).is_some() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if !declared {
        return None;
    }
    let mut importers = importers.into_iter().collect::<Vec<_>>();
    importers.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
    let mut possible = Vec::new();
    let mut files = BTreeSet::new();
    let bound = report["analysis"]["bounds"]["maxTargets"].as_u64()? as usize;
    let omitted = importers.len().saturating_sub(bound);
    for (from, edge) in importers.into_iter().take(bound) {
        let node = nodes.get(from)?;
        let name = node["name"].as_str()?;
        let file = node["filePath"].as_str()?;
        let cite = edge["evidence"].as_array()?.first()?;
        let line = cite["startLine"].as_u64()?;
        if !matches!(node["kind"].as_str(), Some("module" | "test"))
            || cite["filePath"] != file
            || line == 0
            || file == path
        {
            return None;
        }
        files.insert(file);
        possible.push(json!({
            "id":from,"kind":node["kind"],"name":name,"file":file,"distance":1,
            "reason":"IMPORTS_FILE_OF_CHANGED_DECLARATION",
            "via":[{"relation":"imported_by","from":id,"to":from,"evidence":{"file":file,"line":line}}]
        }));
    }
    let lines = change
        .lines
        .iter()
        .map(|(start, end)| json!({"start":start,"end":end}))
        .collect::<Vec<_>>();
    report["changes"] = json!({
        "files":[{"path":path,"status":"modified","hunks":lines.len(),"coverage":{"status":"analyzed","language":"typescript"}}],
        "units":[{"id":id,"kind":"symbol","file":path,"side":"new","lines":lines,"names":[change.name],
            "declarationKind":change.kind,"exported":true,"behavioral":true}]
    });
    report["analysis"]["fileCoverage"]["files"] = json!(1);
    report["analysis"]["fileCoverage"]["analyzed"] = json!(1);
    report["blastRadius"]["known"]["files"] = json!([path]);
    if possible.is_empty() {
        report["blastRadius"]["rationale"] = json!(["WITHIN_CHANGED_FILES"]);
        return Some(());
    }
    let reason = "REVERSE_REACH_NOT_MODELED";
    report["possiblyAffected"] = Value::Array(possible);
    let mut unresolved = Vec::new();
    if omitted != 0 {
        unresolved.push(json!({
            "code":"POSSIBLE_TIER_TRUNCATED","scope":"run","affects":"none",
            "detail":format!("{omitted} possibly affected targets were omitted after reaching maxTargets={bound}")
        }));
    }
    unresolved.push(json!({
        "code":reason,"scope":"node","nodeId":id,"file":path,"affects":"reach",
        "detail":format!("cause=symbol_kind_{}: dependents outside this file are listed only as importers (possible tier)",change.kind)
    }));
    report["unresolved"] = Value::Array(unresolved);
    report["analysis"]["confidence"] = json!({"level":"low","reasons":[reason]});
    report["blastRadius"]["complete"] = json!(false);
    report["blastRadius"]["scope"] = json!("unknown");
    report["blastRadius"]["possible"]["files"] = json!(files.len());
    report["blastRadius"]["possible"]["omitted"] = json!(omitted);
    report["blastRadius"]["rationale"] = json!([reason]);
    Some(())
}
