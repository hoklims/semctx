#![forbid(unsafe_code)]

use serde::Deserialize;
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Deserialize)]
pub struct SetupSelectionConfig {
    pub version: u32,
    #[serde(default)]
    pub languages: HashMap<String, String>,
}

#[derive(Deserialize)]
pub struct DiscoveryObservation {
    pub files: Vec<SelectedFile>,
    pub candidates: Vec<DiscoveryCandidate>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedFile {
    pub rel_path: String,
    pub language: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryCandidate {
    pub rel_path: String,
    pub language: String,
    pub selection_decision: SelectionDecision,
    pub analysis_outcome: Option<AnalysisOutcome>,
    pub reason: String,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelectionDecision {
    Selected,
    Excluded,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisOutcome {
    NotApplicable,
    Disabled,
    Unsupported,
    Failed,
}

const ROOT_LIMIT: usize = 20;
const SAMPLE_LIMIT: usize = 3;
const INCLUDE_LIMIT: usize = 20;
const PATH_BYTES: usize = 240;

fn js_order(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn display_path(path: &str) -> bool {
    path.len() <= PATH_BYTES
        && !path.chars().any(|value| {
            matches!(value, '\u{00}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{61c}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn exact_include(path: &str) -> bool {
    display_path(path)
        && !matches!(path.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
        && !path.contains(['*', '?', '[', ']', '{', '}', '(', ')', '!', '\\'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn source_root(path: &str) -> &str {
    let src = path.match_indices("src").find(|(offset, _)| {
        (*offset == 0 || path.as_bytes()[offset - 1] == b'/')
            && matches!(path.as_bytes().get(offset + 3), None | Some(b'/'))
    });
    let prefix = match src {
        Some((offset, _)) => &path[..offset.saturating_sub(1)],
        None => path.rsplit_once('/').map_or("", |(prefix, _)| prefix),
    };
    if prefix.is_empty() { "." } else { prefix }
}

#[derive(Default)]
struct Summary<'a> {
    observed: usize,
    selected: usize,
    excluded: usize,
    unavailable: usize,
    reasons: BTreeMap<&'a str, usize>,
}

impl<'a> Summary<'a> {
    fn observe(&mut self, candidate: &'a DiscoveryCandidate, selected: bool) {
        self.observed += 1;
        if selected {
            self.selected += 1;
        } else if candidate.selection_decision == SelectionDecision::Excluded {
            self.excluded += 1;
        } else {
            self.unavailable += 1;
        }
        *self.reasons.entry(candidate.reason.as_str()).or_default() += 1;
    }

    fn counts(&self) -> Value {
        json!({"observed": self.observed, "selected": self.selected, "excluded": self.excluded, "unavailable": self.unavailable})
    }

    fn reason_counts(&self) -> Vec<Value> {
        self.reasons
            .iter()
            .map(|(reason, count)| json!({"reason": reason, "count": count}))
            .collect()
    }

    fn has_gap(&self) -> bool {
        self.excluded + self.unavailable > 0
    }
}

#[derive(Default)]
struct Root<'a> {
    summary: Summary<'a>,
    samples: Vec<&'a str>,
}

fn project_setup_scope(config: &SetupSelectionConfig, discovery: &DiscoveryObservation) -> Value {
    let include_rust = config.version == 2 && config.languages.contains_key("rust");
    let mut candidates: Vec<_> = discovery
        .candidates
        .iter()
        .filter(|candidate| {
            matches!(candidate.language.as_str(), "typescript" | "python")
                || (include_rust && candidate.language == "rust")
        })
        .collect();
    candidates.sort_by(|left, right| js_order(&left.rel_path, &right.rel_path));
    let selected: HashSet<_> = discovery
        .files
        .iter()
        .map(|file| file.rel_path.as_str())
        .collect();
    let mut totals = Summary::default();
    let mut grouped: HashMap<&str, Root<'_>> = HashMap::new();
    let mut includes = HashSet::new();
    let mut unproposable = 0;
    for candidate in candidates {
        let path = candidate.rel_path.as_str();
        let group = grouped.entry(source_root(path)).or_default();
        let is_selected = selected.contains(path);
        totals.observe(candidate, is_selected);
        group.summary.observe(candidate, is_selected);
        if group.samples.len() < SAMPLE_LIMIT && display_path(path) {
            group.samples.push(path);
        }
        if config.version == 2
            && config
                .languages
                .get(&candidate.language)
                .map(String::as_str)
                == Some("on")
            && candidate.selection_decision == SelectionDecision::Excluded
            && candidate.reason == "INCLUDE_MISS"
            && matches!(
                candidate.analysis_outcome,
                None | Some(AnalysisOutcome::NotApplicable)
            )
        {
            if exact_include(path) {
                includes.insert(path);
            } else {
                unproposable += 1;
            }
        }
    }
    let roots_total = grouped.len();
    let mut grouped: Vec<_> = grouped
        .into_iter()
        .filter(|(path, _)| display_path(path))
        .collect();
    grouped.sort_by(|(left, l), (right, r)| {
        r.summary
            .has_gap()
            .cmp(&l.summary.has_gap())
            .then_with(|| js_order(left, right))
    });
    let roots: Vec<_> = grouped.into_iter().take(ROOT_LIMIT).map(|(path, group)| {
        let summary = group.summary;
        json!({"root": path, "counts": summary.counts(), "reasonCounts": summary.reason_counts(),
            "samplePaths": group.samples, "samplePathsOmitted": summary.observed - group.samples.len()})
    }).collect();
    let includes_total = includes.len();
    let mut includes: Vec<_> = includes.into_iter().collect();
    includes.sort_by(|left, right| js_order(left, right));
    includes.truncate(INCLUDE_LIMIT);
    let source_families = if include_rust {
        json!(["typescript", "python", "rust"])
    } else {
        json!(["typescript", "python"])
    };
    json!({
        "schemaVersion": 1, "basis": "observed-discovery", "sourceFamilies": source_families,
        "counts": totals.counts(), "reasonCounts": totals.reason_counts(), "roots": roots,
        "rootsTotal": roots_total, "rootsOmitted": roots_total - roots.len(), "proposedIncludes": includes,
        "proposedIncludesTotal": includes_total, "proposedIncludesOmitted": includes_total - includes.len(),
        "unproposableIncludeMisses": unproposable, "applyRequired": true
    })
}

pub fn summarize_setup_selection(
    config: &SetupSelectionConfig,
    discovery: &DiscoveryObservation,
) -> Value {
    let scope = project_setup_scope(config, discovery);
    let files = &discovery.files;
    let candidates = &discovery.candidates;
    let mut selected_by_language = [0usize; 5];
    let mut rust = 0usize;
    for file in files {
        let index = match file.language.as_str() {
            "typescript" => 0,
            "javascript" => 1,
            "python" => 2,
            "markdown" => 3,
            "sql" => 4,
            "rust" => {
                rust += 1;
                continue;
            }
            _ => continue,
        };
        selected_by_language[index] += 1;
    }
    let [typescript, javascript, python, markdown, sql] = selected_by_language;
    let mut excluded = 0usize;
    let mut disabled = 0usize;
    let mut unsupported = 0usize;
    let mut failed = 0usize;
    for candidate in candidates {
        excluded += usize::from(candidate.selection_decision == SelectionDecision::Excluded);
        match candidate.analysis_outcome {
            Some(AnalysisOutcome::Disabled) => disabled += 1,
            Some(AnalysisOutcome::Unsupported) => unsupported += 1,
            Some(AnalysisOutcome::Failed) => failed += 1,
            _ => (),
        }
    }
    let mut by_language = serde_json::Map::new();
    by_language.insert("typescript".to_owned(), json!(typescript));
    by_language.insert("javascript".to_owned(), json!(javascript));
    by_language.insert("python".to_owned(), json!(python));
    by_language.insert("markdown".to_owned(), json!(markdown));
    by_language.insert("sql".to_owned(), json!(sql));
    if config.languages.get("rust").map(String::as_str) == Some("on") {
        by_language.insert("rust".to_owned(), json!(rust));
    }
    json!({
        "scope": scope,
        "selectedFiles": files.len(),
        "selectedByLanguage": Value::Object(by_language),
        "excluded": excluded, "disabled": disabled, "unsupported": unsupported, "failed": failed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_rust_files_in_selected_by_language_when_rust_is_enabled() {
        let config = SetupSelectionConfig {
            version: 2,
            languages: [
                ("typescript", "on"),
                ("python", "on"),
                ("markdown", "on"),
                ("sql", "on"),
                ("rust", "on"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        };
        let discovery = DiscoveryObservation {
            files: vec![
                SelectedFile {
                    rel_path: "apps/web/src/api.ts".to_owned(),
                    language: "typescript".to_owned(),
                },
                SelectedFile {
                    rel_path: "packages/lib/src/user.ts".to_owned(),
                    language: "typescript".to_owned(),
                },
                SelectedFile {
                    rel_path: "packages/lib/src/feature.py".to_owned(),
                    language: "python".to_owned(),
                },
                SelectedFile {
                    rel_path: "crates/core/src/lib.rs".to_owned(),
                    language: "rust".to_owned(),
                },
            ],
            candidates: vec![
                DiscoveryCandidate {
                    rel_path: "apps/web/src/api.ts".to_owned(),
                    language: "typescript".to_owned(),
                    selection_decision: SelectionDecision::Selected,
                    analysis_outcome: None,
                    reason: "SELECTED".to_owned(),
                },
                DiscoveryCandidate {
                    rel_path: "packages/lib/src/user.ts".to_owned(),
                    language: "typescript".to_owned(),
                    selection_decision: SelectionDecision::Selected,
                    analysis_outcome: None,
                    reason: "SELECTED".to_owned(),
                },
                DiscoveryCandidate {
                    rel_path: "packages/lib/src/feature.py".to_owned(),
                    language: "python".to_owned(),
                    selection_decision: SelectionDecision::Selected,
                    analysis_outcome: None,
                    reason: "SELECTED".to_owned(),
                },
                DiscoveryCandidate {
                    rel_path: "crates/core/src/lib.rs".to_owned(),
                    language: "rust".to_owned(),
                    selection_decision: SelectionDecision::Selected,
                    analysis_outcome: None,
                    reason: "SELECTED".to_owned(),
                },
            ],
        };
        let summary = summarize_setup_selection(&config, &discovery);
        assert_eq!(summary["selectedFiles"], 4);
        assert_eq!(
            summary["selectedByLanguage"],
            json!({
                "typescript": 2,
                "javascript": 0,
                "python": 1,
                "markdown": 0,
                "sql": 0,
                "rust": 1
            })
        );
    }

    #[test]
    fn omits_rust_key_when_rust_is_not_enabled() {
        let config = SetupSelectionConfig {
            version: 2,
            languages: [("typescript", "on"), ("python", "on")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        };
        let discovery = DiscoveryObservation {
            files: vec![SelectedFile {
                rel_path: "src/main.ts".to_owned(),
                language: "typescript".to_owned(),
            }],
            candidates: vec![],
        };
        let summary = summarize_setup_selection(&config, &discovery);
        assert!(summary["selectedByLanguage"].get("rust").is_none());
    }

    #[test]
    fn includes_rust_in_scope_when_v2_config_enables_or_declares_rust() {
        let on_config = SetupSelectionConfig {
            version: 2,
            languages: [("typescript", "on"), ("python", "on"), ("rust", "on")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        };
        let discovery = DiscoveryObservation {
            files: vec![SelectedFile {
                rel_path: "crates/core/src/lib.rs".to_owned(),
                language: "rust".to_owned(),
            }],
            candidates: vec![
                DiscoveryCandidate {
                    rel_path: "crates/core/src/lib.rs".to_owned(),
                    language: "rust".to_owned(),
                    selection_decision: SelectionDecision::Selected,
                    analysis_outcome: None,
                    reason: "SELECTED".to_owned(),
                },
                DiscoveryCandidate {
                    rel_path: "crates/core/src/missed.rs".to_owned(),
                    language: "rust".to_owned(),
                    selection_decision: SelectionDecision::Excluded,
                    analysis_outcome: Some(AnalysisOutcome::NotApplicable),
                    reason: "INCLUDE_MISS".to_owned(),
                },
                DiscoveryCandidate {
                    rel_path: "crates/core/src/excluded.rs".to_owned(),
                    language: "rust".to_owned(),
                    selection_decision: SelectionDecision::Excluded,
                    analysis_outcome: Some(AnalysisOutcome::NotApplicable),
                    reason: "EXCLUDE_MATCH".to_owned(),
                },
                DiscoveryCandidate {
                    rel_path: "crates/core/src/broken.rs".to_owned(),
                    language: "rust".to_owned(),
                    selection_decision: SelectionDecision::Selected,
                    analysis_outcome: Some(AnalysisOutcome::Failed),
                    reason: "READ_FAILED".to_owned(),
                },
            ],
        };
        let summary = summarize_setup_selection(&on_config, &discovery);
        let scope = &summary["scope"];
        assert_eq!(scope["sourceFamilies"], json!(["typescript", "python", "rust"]));
        assert_eq!(
            scope["counts"],
            json!({"observed": 4, "selected": 1, "excluded": 2, "unavailable": 1})
        );
        assert_eq!(
            scope["reasonCounts"],
            json!([
                {"reason": "EXCLUDE_MATCH", "count": 1},
                {"reason": "INCLUDE_MISS", "count": 1},
                {"reason": "READ_FAILED", "count": 1},
                {"reason": "SELECTED", "count": 1}
            ])
        );
        assert_eq!(scope["roots"][0]["root"], "crates/core");
        assert_eq!(
            scope["proposedIncludes"],
            json!(["crates/core/src/missed.rs"])
        );

        let off_config = SetupSelectionConfig {
            version: 2,
            languages: [("typescript", "on"), ("rust", "off")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        };
        let off_discovery = DiscoveryObservation {
            files: vec![],
            candidates: vec![
                DiscoveryCandidate {
                    rel_path: "crates/core/src/lib.rs".to_owned(),
                    language: "rust".to_owned(),
                    selection_decision: SelectionDecision::Selected,
                    analysis_outcome: Some(AnalysisOutcome::Disabled),
                    reason: "LANGUAGE_DISABLED".to_owned(),
                },
                DiscoveryCandidate {
                    rel_path: "crates/core/src/missed.rs".to_owned(),
                    language: "rust".to_owned(),
                    selection_decision: SelectionDecision::Excluded,
                    analysis_outcome: Some(AnalysisOutcome::NotApplicable),
                    reason: "INCLUDE_MISS".to_owned(),
                },
            ],
        };
        let off_summary = summarize_setup_selection(&off_config, &off_discovery);
        assert_eq!(
            off_summary["scope"]["sourceFamilies"],
            json!(["typescript", "python", "rust"])
        );
        assert_eq!(
            off_summary["scope"]["counts"],
            json!({"observed": 2, "selected": 0, "excluded": 1, "unavailable": 1})
        );
        assert_eq!(off_summary["scope"]["proposedIncludes"], json!([]));
        assert!(off_summary["selectedByLanguage"].get("rust").is_none());

        let v1_config = SetupSelectionConfig {
            version: 1,
            languages: [("rust", "on")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        };
        let v1_summary = summarize_setup_selection(&v1_config, &discovery);
        assert_eq!(
            v1_summary["scope"]["sourceFamilies"],
            json!(["typescript", "python"])
        );
        assert_eq!(
            v1_summary["scope"]["counts"],
            json!({"observed": 0, "selected": 0, "excluded": 0, "unavailable": 0})
        );
    }
}
