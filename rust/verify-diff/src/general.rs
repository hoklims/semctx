use semctx_co_change::CoChange;
use semctx_observed_diff::{
    DiffStatus, ParsedDiffChanges, UnscopedReason, parse_unified_diff_changes,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{ConfigScope, Graph, Index, Node, Source, VerifyDiffError, compute_verification};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NodeRangeSide {
    Old,
    New,
}

pub struct DiffVerification {
    pub report: Value,
    pub impacted_nodes: usize,
    pub changes: ParsedDiffChanges,
}

pub fn compute_diff(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    side: NodeRangeSide,
    co_changes: &[CoChange],
) -> Result<DiffVerification, VerifyDiffError> {
    let changes =
        parse_unified_diff_changes(patch).map_err(|_| VerifyDiffError::UnsupportedPatch)?;
    if changes
        .unscoped
        .iter()
        .any(|block| block.reason != UnscopedReason::RenameOnly)
    {
        return Err(VerifyDiffError::UnsupportedPatch);
    }
    let mut files = BTreeMap::new();
    let mut whole_files = HashSet::new();
    for file in &changes.files {
        if files
            .insert(file.path.as_str(), file.hunks.clone())
            .is_some()
        {
            return Err(VerifyDiffError::UnsupportedPatch);
        }
        if file.whole_file {
            whole_files.insert(file.path.as_str());
        }
    }
    let mut verification = compute_verification(
        || Ok((files, whole_files)),
        rows,
        config,
        co_changes,
        Source::General(side),
        ConfigScope::General,
        None,
    )?;
    if changes.files.is_empty() && !changes.scope_paths.is_empty() {
        verification.report["unknowns"] = json!([format!(
            "The diff names paths with no content hunks (rename, binary or mode-only change); their contents were not compared:{}.",
            changes.scope_paths.join(", ")
        )]);
    }
    Ok(DiffVerification {
        report: verification.report,
        impacted_nodes: verification.impacted_nodes,
        changes,
    })
}

/// Recompute the base-side rules against the tests available in the
/// already indexed head. A deleted symbol can only keep an exemption
/// when one of its original tests still exists.
pub fn compute_range_base(
    changes: &ParsedDiffChanges,
    base_rows: &Value,
    head_rows: &Value,
    head_report: &Value,
    config: &Value,
) -> Result<Value, VerifyDiffError> {
    let graph = Graph::deserialize(&head_rows["graph"]).map_err(VerifyDiffError::InvalidFacts)?;
    let index = Index::new(&graph);
    let mut renamed = HashMap::new();
    let mut files = BTreeMap::new();
    let mut whole_files = HashSet::new();
    for file in &changes.files {
        if file.status == DiffStatus::Added {
            continue;
        }
        let path = file.old_path.as_deref().unwrap_or(&file.path);
        if file.status == DiffStatus::Renamed {
            renamed.insert(file.path.as_str(), path);
        }
        if files.insert(path, file.hunks.clone()).is_some() {
            return Err(VerifyDiffError::UnsupportedPatch);
        }
        if file.whole_file {
            whole_files.insert(path);
        }
    }
    let mut moved = HashMap::new();
    for node in &graph.nodes {
        if let Some(old_path) = node.file_path.and_then(|path| renamed.get(path)) {
            moved
                .entry((*old_path, node.kind, node.name))
                .and_modify(|candidate| *candidate = None)
                .or_insert(Some(node.id));
        }
    }
    let mut reported = HashSet::new();
    for finding in head_report["findings"].as_array().into_iter().flatten() {
        let Some(rule) = finding["rule"].as_str() else {
            continue;
        };
        for id in finding["nodeIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            reported.insert((rule, id));
        }
    }
    let coverage = HeadCoverage {
        index,
        moved,
        reported,
    };
    Ok(compute_verification(
        || Ok((files, whole_files)),
        base_rows,
        config,
        &[],
        Source::General(NodeRangeSide::Old),
        ConfigScope::General,
        Some(&coverage),
    )?
    .report)
}

pub(super) struct HeadCoverage<'a> {
    index: Index<'a>,
    moved: HashMap<(&'a str, &'a str, &'a str), Option<&'a str>>,
    reported: HashSet<(&'a str, &'a str)>,
}

impl<'a> HeadCoverage<'a> {
    fn survivor_id(&self, old: &Node<'_>) -> Option<&'a str> {
        if let Some(node) = self.index.nodes.get(old.id) {
            return Some(node.id);
        }
        // Never pick one candidate arbitrarily from an ambiguous rename.
        self.moved
            .get(&(old.file_path?, old.kind, old.name))
            .copied()
            .flatten()
    }

    pub(super) fn reported(&self, rule: &str, old: &Node<'_>) -> bool {
        self.survivor_id(old)
            .is_some_and(|id| self.reported.contains(&(rule, id)))
    }

    pub(super) fn tested<'b>(&self, old: &Node<'b>, base: &Index<'b>) -> bool {
        let tests = match self.survivor_id(old) {
            Some(id) => self.index.out(id, "tested_by"),
            None => base.out(old.id, "tested_by"),
        };
        tests.iter().any(|id| {
            self.index
                .nodes
                .get(id)
                .is_some_and(|node| node.kind == "test")
        })
    }
}
