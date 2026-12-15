//! Path-only impact is distinct from a content hunk. Only a local Git
//! preimage analyzed by the pinned compiler can account for a missing path.
use super::source::{Provenance, ResolvedSource};
use semctx_observed_diff::{DiffStatus, ParsedDiffChanges, UnscopedReason};
use semctx_typescript_index::{CapturedAnalysisInputs, ExtractedAnalysis};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Default)]
pub(super) struct RemovedPaths {
    paths: BTreeMap<String, Option<String>>,
    tests: BTreeSet<String>,
}

impl RemovedPaths {
    pub(super) fn from_git(
        config: &Value,
        source: &ResolvedSource,
        changes: &ParsedDiffChanges,
    ) -> Self {
        let mut removed = Self::default();
        if source.provenance != Provenance::Proven
            || source.resolved_head_sha.is_none()
            || config.get("analysisProfile").is_some()
            || !(config["version"] == 1
                || config["version"] == 2 && config["selectionMode"] == "globs-v1")
        {
            return removed;
        }
        for file in &changes.files {
            match file.status {
                DiffStatus::Deleted => {
                    removed.paths.insert(file.path.clone(), None);
                }
                DiffStatus::Renamed => {
                    if let Some(old) = &file.old_path {
                        removed.paths.insert(old.clone(), Some(file.path.clone()));
                    }
                }
                _ => {}
            }
        }
        for block in &changes.unscoped {
            if block.reason == UnscopedReason::RenameOnly
                && let [from, to] = block.paths.as_slice()
            {
                removed.paths.insert(from.clone(), Some(to.clone()));
            }
        }
        removed
    }

    pub(super) fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    // Git's unstaged diff omits untracked replacements. Their graph cannot
    // stand in for the staged deletion, even when the bytes are identical.
    pub(super) fn all_absent(&self, root: &Path) -> bool {
        self.paths.keys().all(|path| {
            std::fs::symlink_metadata(root.join(path))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
    }

    pub(super) fn covers_preimage(&self, path: &str, candidates: &[Value]) -> bool {
        self.paths.get(path).is_some_and(|destination| {
            destination.as_deref().is_none_or(|new| {
                candidates.iter().any(|entry| {
                    entry["path"] == new
                        && entry["selectionDecision"] == "selected"
                        && entry["analysisOutcome"] == "analyzed"
                })
            })
        })
    }

    // Both values come from the pinned backend's fresh extraction of the
    // immutable Git tree. An exclusion or an unsupported file earns nothing.
    pub(super) fn retain_analyzed(
        &mut self,
        captured: &CapturedAnalysisInputs,
        base: &ExtractedAnalysis,
    ) {
        if self.is_empty() {
            return;
        }
        let identity = &captured.manifest["nativePreview"];
        let Some(compiler) = identity["compiler"].as_str().filter(|_| {
            captured.request["nativePreview"] == *identity
                && identity["partial"] != true
                && base.sidecar["partial"] != true
                && base.workspace["diagnostics"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
        }) else {
            self.paths.clear();
            return;
        };
        let producer = json!({
            "identity": "@semantic-context/ts-analyzer/experimental-native-r0",
            "version": format!("7.1.0-dev/{compiler}")
        });
        let inputs: BTreeSet<_> = captured.manifest["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|file| file["path"].as_str())
            .collect();
        let mut analyzed = BTreeSet::new();
        for entry in &base.discovery_ledger {
            let scope = &entry["scope"];
            let Some([path]) = scope["selectedPaths"].as_array().map(Vec::as_slice) else {
                continue;
            };
            if let Some(path) = path.as_str()
                && self.paths.contains_key(path)
                && inputs.contains(path)
                && matches!(
                    scope["language"].as_str(),
                    Some("typescript" | "javascript")
                )
                && scope["dialectVersion"] == "7.1.0-dev"
                && entry["selectionDecision"] == "selected"
                && entry["analysisOutcome"] == "analyzed"
                && entry["analysisReasons"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
                && entry["selectedProducer"] == producer
            {
                analyzed.insert(path);
            }
        }
        self.paths
            .retain(|path, _| analyzed.contains(path.as_str()));
        self.tests = linked_tests(&base.rows["graph"], &analyzed);
    }

    pub(super) fn disclose(&self, report: &mut Value, rows: &Value, scope_paths: &[String]) {
        if self.is_empty() {
            return;
        }
        report["changedFiles"] = json!(scope_paths);
        super::append_unknown(
            report,
            format!(
                "Git base analysis covers the former paths ({}). Surviving tests are advisory.",
                self.paths.keys().cloned().collect::<Vec<_>>().join(", ")
            ),
        );
        // Recommend only surviving tests. Historical associations do not
        // discharge a guard or invent changed symbols for a pure move.
        let current = &rows["graph"];
        let moved = self.paths.values().filter_map(Option::as_deref).collect();
        let linked = linked_tests(current, &moved);
        let Some(tests) = report["recommendedTests"].as_array_mut() else {
            return;
        };
        for node in current["nodes"].as_array().into_iter().flatten() {
            if node["kind"] == "test"
                && let Some(id) = node["id"].as_str()
                && (self.tests.contains(id) || linked.contains(id))
                && let Some(file) = node["filePath"].as_str()
            {
                let test = json!({"file":file,"name":node["name"]});
                if !tests.contains(&test) {
                    tests.push(test);
                }
            }
        }
    }
}

fn linked_tests(graph: &Value, paths: &BTreeSet<&str>) -> BTreeSet<String> {
    let nodes: BTreeSet<_> = graph["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|node| node["filePath"].as_str().is_some_and(|p| paths.contains(p)))
        .filter_map(|node| node["id"].as_str())
        .collect();
    graph["edges"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|edge| {
            edge["kind"] == "tested_by"
                && edge["from"].as_str().is_some_and(|id| nodes.contains(id))
        })
        .filter_map(|edge| edge["to"].as_str().map(str::to_owned))
        .collect()
}
