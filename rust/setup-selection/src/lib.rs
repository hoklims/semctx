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
    let mut candidates: Vec<_> = discovery
        .candidates
        .iter()
        .filter(|candidate| matches!(candidate.language.as_str(), "typescript" | "python"))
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
    json!({
        "schemaVersion": 1, "basis": "observed-discovery", "sourceFamilies": ["typescript", "python"],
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
    for file in files {
        let index = match file.language.as_str() {
            "typescript" => 0,
            "javascript" => 1,
            "python" => 2,
            "markdown" => 3,
            "sql" => 4,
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
    json!({
        "scope": scope,
        "selectedFiles": files.len(),
        "selectedByLanguage": {
            "typescript": typescript, "javascript": javascript, "python": python,
            "markdown": markdown, "sql": sql
        },
        "excluded": excluded, "disabled": disabled, "unsupported": unsupported, "failed": failed
    })
}
