//! Path-only impact is distinct from a content hunk. Only an analyzed local
//! Git preimage (or a base-proved exclusion for pure deletions) can account
//! for a missing path in its own language.
use super::source::{Provenance, ResolvedSource};
use semctx_observed_diff::{DiffStatus, ParsedDiffChanges, UnscopedReason};
use semctx_typescript_index::{CapturedAnalysisInputs, ExtractedAnalysis};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BaseCoverage {
    AnalyzedComplete,
    AnalyzedPartial,
    Excluded,
}

impl BaseCoverage {
    pub(super) fn requires_partial_negative_warning(self) -> bool {
        matches!(self, Self::AnalyzedPartial)
    }
}

struct RemovedEntry {
    destination: Option<String>,
    coverage: Option<BaseCoverage>,
}

#[derive(Default)]
pub(super) struct RemovedPaths {
    paths: BTreeMap<String, RemovedEntry>,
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
                    removed.paths.insert(
                        file.path.clone(),
                        RemovedEntry {
                            destination: None,
                            coverage: None,
                        },
                    );
                }
                DiffStatus::Renamed => {
                    if let Some(old) = &file.old_path {
                        removed.paths.insert(
                            old.clone(),
                            RemovedEntry {
                                destination: Some(file.path.clone()),
                                coverage: None,
                            },
                        );
                    }
                }
                _ => {}
            }
        }
        for block in &changes.unscoped {
            match block.reason {
                UnscopedReason::RenameOnly => {
                    if let [from, to] = block.paths.as_slice() {
                        removed.paths.insert(
                            from.clone(),
                            RemovedEntry {
                                destination: Some(to.clone()),
                                coverage: None,
                            },
                        );
                    }
                }
                UnscopedReason::EmptyDeleted => {
                    if let [path] = block.paths.as_slice() {
                        removed.paths.insert(
                            path.clone(),
                            RemovedEntry {
                                destination: None,
                                coverage: None,
                            },
                        );
                    }
                }
                _ => {}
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

    pub(super) fn covered_preimage(
        &self,
        path: &str,
        candidates: &[Value],
        decisions: Option<&[Value]>,
    ) -> Option<BaseCoverage> {
        let entry = self.paths.get(path)?;
        let coverage = entry.coverage?;
        let destination_ok = entry.destination.as_deref().is_none_or(|new| {
            candidates.iter().any(|candidate| {
                candidate["path"] == new
                    && match coverage {
                        BaseCoverage::AnalyzedComplete | BaseCoverage::AnalyzedPartial => {
                            candidate["selectionDecision"] == "selected"
                                && candidate["analysisOutcome"] == "analyzed"
                                && !super::candidate_has_load_bearing_gate_failure(
                                    candidate, decisions,
                                )
                        }
                        BaseCoverage::Excluded => {
                            (candidate["selectionDecision"] == "selected"
                                && candidate["analysisOutcome"] == "analyzed"
                                && !super::candidate_has_load_bearing_gate_failure(
                                    candidate, decisions,
                                ))
                                || (candidate["selectionDecision"] == "excluded"
                                    && candidate["analysisOutcome"] == "not_applicable")
                        }
                    }
            })
        });
        destination_ok.then_some(coverage)
    }

    pub(super) fn covers_preimage(
        &self,
        path: &str,
        candidates: &[Value],
        decisions: Option<&[Value]>,
    ) -> bool {
        self.covered_preimage(path, candidates, decisions).is_some()
    }

    #[cfg(feature = "native-analysis-preview")]
    pub(super) fn covers_v1(&self, path: &str, current: &BTreeSet<&str>) -> bool {
        self.paths.get(path).is_some_and(|entry| {
            let Some(coverage) = entry.coverage else {
                return false;
            };
            entry
                .destination
                .as_deref()
                .is_none_or(|new| coverage != BaseCoverage::Excluded && current.contains(new))
        })
    }

    // Both ends of a move must be real migration nodes. The v1 inventory
    // also observes excluded paths, which supply no coverage.
    #[cfg(feature = "native-analysis-preview")]
    pub(super) fn retain_migrations(&mut self, base: &Value, head: &Value) {
        self.retain_verified(&BTreeMap::new(), Some((base, head)));
    }

    fn retain_verified(
        &mut self,
        classified: &BTreeMap<&str, BaseCoverage>,
        sql: Option<(&Value, &Value)>,
    ) {
        fn migrations(rows: &Value) -> BTreeSet<&str> {
            rows["graph"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|node| node["kind"] == "migration")
                .filter_map(|node| node["filePath"].as_str())
                .collect()
        }
        if self.is_empty() {
            return;
        }
        let (former, current) = sql
            .map(|(base, head)| (migrations(base), migrations(head)))
            .unwrap_or_default();
        self.paths.retain(|path, entry| {
            if let Some(&coverage) = classified.get(path.as_str()) {
                entry.coverage = Some(coverage);
                return true;
            }
            if former.contains(path.as_str())
                && entry
                    .destination
                    .as_deref()
                    .is_none_or(|to| current.contains(to))
            {
                entry.coverage = Some(BaseCoverage::AnalyzedPartial);
                return true;
            }
            false
        });
    }

    // Both values come from the backend's fresh extraction of the immutable
    // Git tree. Disabled, unsupported, or failed base paths earn nothing.
    pub(super) fn retain_analyzed(
        &mut self,
        captured: &CapturedAnalysisInputs,
        base: &ExtractedAnalysis,
        head: &Value,
    ) {
        if self.is_empty() {
            return;
        }
        let Some(config_version) = captured.manifest["config"]["version"]
            .as_u64()
            .filter(|v| matches!(v, 1 | 2))
        else {
            self.paths.clear();
            return;
        };
        if base.sidecar["partial"] == true
            || !base.workspace["diagnostics"]
                .as_array()
                .is_some_and(Vec::is_empty)
        {
            self.paths.clear();
            return;
        }
        #[cfg(feature = "native-analysis-preview")]
        let preview_compiler: Option<&str> = {
            let identity = &captured.manifest["nativePreview"];
            let Some(compiler) = identity["compiler"].as_str().filter(|_| {
                captured.request["nativePreview"] == *identity && identity["partial"] != true
            }) else {
                self.paths.clear();
                return;
            };
            Some(compiler)
        };
        #[cfg(not(feature = "native-analysis-preview"))]
        let preview_compiler: Option<&str> = None;
        let inputs: BTreeSet<_> = captured.manifest["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|file| file["path"].as_str())
            .collect();
        let mut seen = BTreeSet::new();
        let mut duplicate = BTreeSet::new();
        let mut classified: BTreeMap<&str, BaseCoverage> = BTreeMap::new();
        for entry in &base.discovery_ledger {
            let scope = &entry["scope"];
            let Some([path]) = scope["selectedPaths"].as_array().map(Vec::as_slice) else {
                continue;
            };
            let Some(path) = path.as_str() else {
                continue;
            };
            if !self.paths.contains_key(path) {
                continue;
            }
            if !seen.insert(path) {
                duplicate.insert(path);
                classified.remove(path);
                continue;
            }
            if duplicate.contains(path) {
                continue;
            }
            if inputs.contains(path)
                && valid_analyzed_entry(entry, config_version, preview_compiler)
            {
                let Some(reasons) = entry["analysisReasons"].as_array() else {
                    continue;
                };
                if !reasons.iter().all(Value::is_string) {
                    continue;
                }
                let complete =
                    reasons.is_empty() && entry_negative_evidence_eligible(&base.sidecar, entry);
                classified.insert(
                    path,
                    if complete {
                        BaseCoverage::AnalyzedComplete
                    } else {
                        BaseCoverage::AnalyzedPartial
                    },
                );
            } else if !inputs.contains(path) && is_proved_base_excluded(entry) {
                classified.insert(path, BaseCoverage::Excluded);
            }
        }
        let analyzed_paths: BTreeSet<&str> = classified
            .iter()
            .filter_map(|(&path, &coverage)| (coverage != BaseCoverage::Excluded).then_some(path))
            .collect();
        // The v1 compiler path projects SQL with the same native reader.
        // Keep v2's per-language capability checks independent.
        let sql = (config_version == 1).then_some((&base.rows, head));
        self.retain_verified(&classified, sql);
        self.tests = linked_tests(&base.rows["graph"], &analyzed_paths);
    }

    pub(super) fn disclose(
        &self,
        report: &mut Value,
        rows: &Value,
        candidates: Option<&[Value]>,
        decisions: Option<&[Value]>,
    ) {
        let mut disclosed = Vec::new();
        let mut moved = BTreeSet::new();
        for (path, entry) in &self.paths {
            let Some(coverage) = entry.coverage else {
                continue;
            };
            if coverage == BaseCoverage::Excluded {
                continue;
            }
            if let Some(candidates) = candidates
                && self.covered_preimage(path, candidates, decisions).is_none()
            {
                continue;
            }
            disclosed.push(path.clone());
            if let Some(dest) = entry.destination.as_deref() {
                moved.insert(dest);
            }
        }
        if disclosed.is_empty() {
            return;
        }
        super::append_unknown(
            report,
            format!(
                "Git base analysis covers the former paths ({}). Surviving tests are advisory.",
                disclosed.join(", ")
            ),
        );
        // Recommend only surviving tests. Historical associations do not
        // discharge a guard or invent changed symbols for a pure move.
        let current = &rows["graph"];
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

fn valid_analyzed_entry(
    entry: &Value,
    config_version: u64,
    preview_compiler: Option<&str>,
) -> bool {
    if entry["selectionDecision"] != "selected" || entry["analysisOutcome"] != "analyzed" {
        return false;
    }
    let scope = &entry["scope"];
    let Some(language) = scope["language"].as_str() else {
        return false;
    };
    let dialect = &scope["dialectVersion"];
    let producer = &entry["selectedProducer"];
    match preview_compiler {
        Some(compiler) => match language {
            "typescript" => {
                dialect == "7.1.0-dev"
                    && *producer
                        == json!({
                            "identity": "@semantic-context/ts-analyzer/experimental-native-r0",
                            "version": format!("7.1.0-dev/{compiler}")
                        })
            }
            "javascript" => {
                config_version == 2
                    && dialect == "7.1.0-dev"
                    && *producer
                        == json!({
                            "identity": "@semantic-context/ts-analyzer/experimental-native-r0",
                            "version": format!("7.1.0-dev/{compiler}")
                        })
            }
            "python" => {
                config_version == 2
                    && dialect == "<=3.12"
                    && *producer
                        == json!({
                            "identity": "@semantic-context/python-extract/experimental-native",
                            "version": env!("CARGO_PKG_VERSION")
                        })
            }
            "rust" => {
                config_version == 2
                    && matches!(dialect.as_str(), Some("2018" | "2021" | "2024"))
                    && *producer
                        == json!({
                            "identity": "@semantic-context/rust-extract/experimental-native",
                            "version": env!("CARGO_PKG_VERSION")
                        })
            }
            "markdown" | "sql" => {
                dialect.is_null()
                    && *producer
                        == json!({
                            "identity": format!("@semantic-context/{language}-index/experimental-native"),
                            "version": env!("CARGO_PKG_VERSION")
                        })
            }
            _ => false,
        },
        None => match language {
            "typescript" => {
                dialect == "5.9.3"
                    && *producer
                        == json!({
                            "identity": "@semantic-context/ts-analyzer",
                            "version": "0.1.0"
                        })
            }
            "javascript" => {
                config_version == 2
                    && dialect == "5.9.3"
                    && *producer
                        == json!({
                            "identity": "@semantic-context/ts-analyzer/javascript",
                            "version": "0.1.0"
                        })
            }
            "python" => {
                config_version == 2
                    && dialect == "<=3.12"
                    && *producer
                        == json!({
                            "identity": "@semantic-context/python-analyzer",
                            "version": "0.1.0"
                        })
            }
            "rust" => {
                config_version == 2
                    && matches!(dialect.as_str(), Some("2018" | "2021" | "2024"))
                    && *producer
                        == json!({
                            "identity": "@semantic-context/rust-analyzer",
                            "version": "0.1.0"
                        })
            }
            "markdown" | "sql" => {
                dialect.is_null()
                    && *producer
                        == json!({
                            "identity": "@semantic-context/ts-analyzer",
                            "version": "0.1.0"
                        })
            }
            _ => false,
        },
    }
}

fn entry_negative_evidence_eligible(sidecar: &Value, entry: &Value) -> bool {
    let producer = &entry["selectedProducer"];
    if producer.is_null() {
        return false;
    }
    let Some(profiles) = sidecar["capabilityProfiles"].as_array() else {
        return false;
    };
    let mut matching = profiles
        .iter()
        .filter(|profile| profile["scope"] == entry["scope"] && profile["producer"] == *producer)
        .peekable();
    matching.peek().is_some() && matching.all(|profile| profile["negativeEvidenceEligible"] == true)
}

fn is_proved_base_excluded(entry: &Value) -> bool {
    entry["selectionDecision"] == "excluded"
        && entry["analysisOutcome"] == "not_applicable"
        && entry["selectionReasons"].as_array().is_some_and(|reasons| {
            !reasons.is_empty()
                && reasons.iter().all(|reason| {
                    matches!(
                        reason.as_str(),
                        Some("EXCLUDE_MATCH" | "INCLUDE_MISS" | "LEGACY_UNSUPPORTED_EXTENSION")
                    )
                })
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_repository::verify::source::{Provenance, ResolvedSource};
    use semctx_observed_diff::{DiffFile, DiffStatus, ParsedDiffChanges};

    fn proven_source() -> ResolvedSource {
        ResolvedSource {
            diff: Vec::new(),
            base: Some("HEAD^".to_owned()),
            head: "HEAD".to_owned(),
            merge_base: Some("a".repeat(40)),
            range: Some("aaaaaaaaaaaa..bbbbbbbbbbbb".to_owned()),
            label: "range".to_owned(),
            provenance: Provenance::Proven,
            resolved_head_sha: Some("b".repeat(40)),
            co_change_head: Some("b".repeat(40)),
        }
    }

    fn v2_config() -> Value {
        json!({
            "version": 2,
            "selectionMode": "globs-v1",
            "languages": {
                "typescript": "on",
                "javascript": "on",
                "python": "on",
                "rust": "on",
                "markdown": "on",
                "sql": "on"
            }
        })
    }

    fn deleted_file(path: &str) -> DiffFile {
        DiffFile {
            path: path.to_owned(),
            old_path: None,
            status: DiffStatus::Deleted,
            hunks: Vec::new(),
            whole_file: false,
        }
    }

    fn renamed_file(old: &str, new: &str) -> DiffFile {
        DiffFile {
            path: new.to_owned(),
            old_path: Some(old.to_owned()),
            status: DiffStatus::Renamed,
            hunks: Vec::new(),
            whole_file: false,
        }
    }

    fn expected_producer(language: &str, compiler: Option<&str>) -> Value {
        match compiler {
            Some(sha) => match language {
                "typescript" | "javascript" => json!({
                    "identity": "@semantic-context/ts-analyzer/experimental-native-r0",
                    "version": format!("7.1.0-dev/{sha}")
                }),
                "python" => json!({
                    "identity": "@semantic-context/python-extract/experimental-native",
                    "version": env!("CARGO_PKG_VERSION")
                }),
                "rust" => json!({
                    "identity": "@semantic-context/rust-extract/experimental-native",
                    "version": env!("CARGO_PKG_VERSION")
                }),
                "markdown" | "sql" => json!({
                    "identity": format!("@semantic-context/{language}-index/experimental-native"),
                    "version": env!("CARGO_PKG_VERSION")
                }),
                _ => Value::Null,
            },
            None => match language {
                "typescript" | "markdown" | "sql" => json!({
                    "identity": "@semantic-context/ts-analyzer",
                    "version": "0.1.0"
                }),
                "javascript" => json!({
                    "identity": "@semantic-context/ts-analyzer/javascript",
                    "version": "0.1.0"
                }),
                "python" => json!({
                    "identity": "@semantic-context/python-analyzer",
                    "version": "0.1.0"
                }),
                "rust" => json!({
                    "identity": "@semantic-context/rust-analyzer",
                    "version": "0.1.0"
                }),
                _ => Value::Null,
            },
        }
    }

    fn expected_dialect(language: &str, compiler: Option<&str>) -> Value {
        match (language, compiler) {
            ("typescript" | "javascript", Some(_)) => json!("7.1.0-dev"),
            ("typescript" | "javascript", None) => json!("5.9.3"),
            ("python", _) => json!("<=3.12"),
            ("rust", _) => json!("2021"),
            ("markdown" | "sql", _) => Value::Null,
            _ => Value::Null,
        }
    }

    #[test]
    fn retain_analyzed_classifies_all_languages_exclusions_and_fail_closed_states() {
        let compiler = cfg!(feature = "native-analysis-preview").then_some("sha256:compiler");
        let files = vec![
            deleted_file("src/a.ts"),
            deleted_file("src/b.js"),
            deleted_file("src/c.py"),
            deleted_file("src/d.rs"),
            deleted_file("docs/e.md"),
            deleted_file("migrations/001.sql"),
            deleted_file("README.txt"),
            deleted_file("src/disabled.py"),
            deleted_file("src/unsupported.d.ts"),
            deleted_file("src/failed.ts"),
            deleted_file("src/dup.ts"),
            renamed_file("src/moved.ts", "src/moved2.ts"),
            renamed_file("src/to_excluded.ts", "discard/to_excluded.ts"),
        ];
        let changes = ParsedDiffChanges {
            files,
            unscoped: Vec::new(),
            scope_paths: Vec::new(),
        };
        let config = v2_config();
        let mut removed = RemovedPaths::from_git(&config, &proven_source(), &changes);

        let mut manifest_files = Vec::new();
        let mut ledger = Vec::new();
        let mut profiles = Vec::new();

        for (path, lang, reasons, neg_eligible) in [
            ("src/a.ts", "typescript", json!([]), true),
            (
                "src/b.js",
                "javascript",
                json!(["JAVASCRIPT_PARTIAL_STATIC_ONLY"]),
                true,
            ),
            ("src/c.py", "python", json!([]), false),
            ("src/d.rs", "rust", json!([]), false),
            ("docs/e.md", "markdown", json!([]), false),
            ("migrations/001.sql", "sql", json!([]), false),
            ("src/moved.ts", "typescript", json!([]), false),
            ("src/to_excluded.ts", "typescript", json!([]), false),
            ("src/dup.ts", "typescript", json!([]), true),
        ] {
            manifest_files.push(json!({"path": path}));
            let scope = json!({
                "selectedPaths": [path],
                "language": lang,
                "dialectVersion": expected_dialect(lang, compiler)
            });
            let producer = expected_producer(lang, compiler);
            ledger.push(json!({
                "scope": scope,
                "selectionDecision": "selected",
                "analysisOutcome": "analyzed",
                "selectionReasons": [],
                "analysisReasons": reasons,
                "selectedProducer": producer
            }));
            profiles.push(json!({
                "scope": scope,
                "producer": producer,
                "negativeEvidenceEligible": neg_eligible
            }));
        }
        // Duplicate ledger row for src/dup.ts must fail closed.
        ledger.push(json!({
            "scope": {
                "selectedPaths": ["src/dup.ts"],
                "language": "typescript",
                "dialectVersion": expected_dialect("typescript", compiler)
            },
            "selectionDecision": "selected",
            "analysisOutcome": "analyzed",
            "selectionReasons": [],
            "analysisReasons": [],
            "selectedProducer": expected_producer("typescript", compiler)
        }));
        // Excluded base file (not in manifest files).
        ledger.push(json!({
            "scope": {"selectedPaths": ["README.txt"], "language": "unknown"},
            "selectionDecision": "excluded",
            "analysisOutcome": "not_applicable",
            "selectionReasons": ["INCLUDE_MISS"],
            "analysisReasons": ["INCLUDE_MISS"]
        }));
        // Disabled / unsupported / failed base entries must never be retained.
        for (path, lang, outcome, reason) in [
            ("src/disabled.py", "python", "disabled", "LANGUAGE_DISABLED"),
            (
                "src/unsupported.d.ts",
                "typescript",
                "unsupported",
                "SOURCE_DECLARATION_FILE_UNSUPPORTED",
            ),
            ("src/failed.ts", "typescript", "failed", "PRODUCER_FAILED"),
        ] {
            ledger.push(json!({
                "scope": {"selectedPaths": [path], "language": lang},
                "selectionDecision": "selected",
                "analysisOutcome": outcome,
                "selectionReasons": [],
                "analysisReasons": [reason]
            }));
        }

        let mut manifest = json!({"config": config, "files": manifest_files});
        let mut request = json!({"config": config});
        if let Some(sha) = compiler {
            let preview = json!({"compiler": sha, "partial": false});
            manifest["nativePreview"] = preview.clone();
            request["nativePreview"] = preview;
        }
        let captured = CapturedAnalysisInputs {
            request,
            input_hash: "sha256:test".to_owned(),
            manifest,
        };
        let extracted = ExtractedAnalysis {
            rows: json!({"graph": {"nodes": [], "edges": []}}),
            sidecar: json!({"capabilityProfiles": profiles}),
            workspace: json!({"diagnostics": []}),
            references: Vec::new(),
            discovery_ledger: ledger,
            parallelism: json!({}),
        };

        removed.retain_analyzed(&captured, &extracted, &json!({}));

        let head_candidates = vec![
            json!({
                "path": "src/moved2.ts",
                "candidateIdentity": "typescript:src/moved2.ts",
                "selectionDecision": "selected",
                "analysisOutcome": "analyzed"
            }),
            json!({
                "path": "discard/to_excluded.ts",
                "candidateIdentity": "typescript:discard/to_excluded.ts",
                "selectionDecision": "excluded",
                "analysisOutcome": "not_applicable"
            }),
        ];
        let passing_decisions = vec![json!({
            "candidateIdentity": "typescript:src/moved2.ts",
            "decisionKind": "exact_subject",
            "gates": {
                "discoveryAndScope": "passed",
                "bindingAndIntegrity": "passed",
                "currentFreshness": "passed",
                "capabilityMatch": "passed",
                "taskRelativeAuthority": "passed",
                "negativeCompleteness": "failed"
            }
        })];
        let failing_decisions = vec![json!({
            "candidateIdentity": "typescript:src/moved2.ts",
            "decisionKind": "exact_subject",
            "gates": {
                "discoveryAndScope": "passed",
                "bindingAndIntegrity": "passed",
                "currentFreshness": "passed",
                "capabilityMatch": "failed",
                "taskRelativeAuthority": "passed",
                "negativeCompleteness": "failed"
            }
        })];

        assert_eq!(
            removed.covered_preimage("src/a.ts", &head_candidates, Some(&passing_decisions)),
            Some(BaseCoverage::AnalyzedComplete)
        );
        assert_eq!(
            removed.covered_preimage("src/b.js", &head_candidates, Some(&passing_decisions)),
            Some(BaseCoverage::AnalyzedPartial)
        );
        assert_eq!(
            removed.covered_preimage("src/c.py", &head_candidates, Some(&passing_decisions)),
            Some(BaseCoverage::AnalyzedPartial)
        );
        assert_eq!(
            removed.covered_preimage("src/d.rs", &head_candidates, Some(&passing_decisions)),
            Some(BaseCoverage::AnalyzedPartial)
        );
        assert_eq!(
            removed.covered_preimage("docs/e.md", &head_candidates, Some(&passing_decisions)),
            Some(BaseCoverage::AnalyzedPartial)
        );
        assert_eq!(
            removed.covered_preimage(
                "migrations/001.sql",
                &head_candidates,
                Some(&passing_decisions)
            ),
            Some(BaseCoverage::AnalyzedPartial)
        );
        assert_eq!(
            removed.covered_preimage("README.txt", &head_candidates, Some(&passing_decisions)),
            Some(BaseCoverage::Excluded)
        );
        assert_eq!(
            removed.covered_preimage("src/moved.ts", &head_candidates, Some(&passing_decisions)),
            Some(BaseCoverage::AnalyzedPartial)
        );
        // Load-bearing gate failure or missing decisions on rename destination must fail closed:
        assert_eq!(
            removed.covered_preimage("src/moved.ts", &head_candidates, Some(&failing_decisions)),
            None
        );
        assert_eq!(
            removed.covered_preimage("src/moved.ts", &head_candidates, None),
            None
        );
        // Negative fail-closed witnesses:
        assert_eq!(
            removed.covered_preimage(
                "src/disabled.py",
                &head_candidates,
                Some(&passing_decisions)
            ),
            None
        );
        assert_eq!(
            removed.covered_preimage(
                "src/unsupported.d.ts",
                &head_candidates,
                Some(&passing_decisions)
            ),
            None
        );
        assert_eq!(
            removed.covered_preimage("src/failed.ts", &head_candidates, Some(&passing_decisions)),
            None
        );
        assert_eq!(
            removed.covered_preimage("src/dup.ts", &head_candidates, Some(&passing_decisions)),
            None
        );
        assert_eq!(
            removed.covered_preimage(
                "src/to_excluded.ts",
                &head_candidates,
                Some(&passing_decisions)
            ),
            None
        );
    }
}
