use semctx_co_change::CoChange;
use semctx_observed_diff::{ParsedDiffChanges, UnscopedReason, parse_unified_diff_changes};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

use crate::{ConfigScope, Source, VerifyDiffError, compute_verification};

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
