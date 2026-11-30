#![forbid(unsafe_code)]

mod history;

pub use history::{GitCapture, HistoryError, HistoryFailure, historical_co_changes};

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Eq, PartialEq)]
pub struct CoChangedFile {
    pub file: String,
    pub commits: u32,
}

#[derive(Debug, Eq, PartialEq)]
pub struct CoChange {
    pub file: String,
    pub co_changed: Vec<CoChangedFile>,
}

pub fn co_changes_from_name_status_log(log_text: &str, changed_files: &[String]) -> Vec<CoChange> {
    let changed: HashSet<_> = changed_files
        .iter()
        .map(|path| normalize_path(path))
        .collect();
    if changed.is_empty() {
        return Vec::new();
    }
    let mut counts: HashMap<_, HashMap<_, u32>> = HashMap::new();

    for commit in log_text.split('\x1e') {
        if changed.len() <= 4
            && !commit.as_bytes().contains(&0x5c)
            && !changed.iter().any(|path| commit.contains(path.as_ref()))
        {
            continue;
        }
        let files = commit_files(commit);
        let changed_here: Vec<_> = files
            .iter()
            .filter(|file| changed.contains(*file))
            .collect();
        if changed_here.is_empty() {
            continue;
        }
        let others: Vec<_> = files
            .iter()
            .filter(|file| !changed.contains(*file))
            .collect();
        for file in changed_here {
            let row = counts.entry(file.clone()).or_default();
            for other in &others {
                *row.entry((*other).clone()).or_default() += 1;
            }
        }
    }

    let mut result = Vec::new();
    let mut rows: Vec<_> = counts.into_iter().collect();
    rows.sort_unstable_by(|(left, _), (right, _)| left.encode_utf16().cmp(right.encode_utf16()));
    for (file, row) in rows {
        let mut ranked: Vec<_> = row
            .into_iter()
            .filter(|(_, commits)| *commits >= 2)
            .collect();
        ranked.sort_unstable_by(|(left, left_count), (right, right_count)| {
            right_count
                .cmp(left_count)
                .then_with(|| left.encode_utf16().cmp(right.encode_utf16()))
        });
        let co_changed: Vec<_> = ranked
            .into_iter()
            .take(8)
            .map(|(file, commits)| CoChangedFile {
                file: file.into_owned(),
                commits,
            })
            .collect();
        if !co_changed.is_empty() {
            result.push(CoChange {
                file: file.into_owned(),
                co_changed,
            });
        }
    }
    result
}

fn commit_files(commit: &str) -> HashSet<Cow<'_, str>> {
    let mut files = HashSet::new();
    for line in commit.lines() {
        let mut fields = line.trim_matches(js_whitespace).split('\t');
        let status = fields.next().unwrap_or_default();
        if let Some(path) = fields.next() {
            files.insert(normalize_log_path(path));
        }
        if status.starts_with(['R', 'C'])
            && let Some(path) = fields.next()
        {
            files.insert(normalize_log_path(path));
        }
    }
    files
}

fn normalize_log_path(path: &str) -> Cow<'_, str> {
    match normalize_path(path) {
        Cow::Borrowed(path) => normalize_path(path),
        Cow::Owned(path) => Cow::Owned(path.strip_prefix("./").unwrap_or(&path).to_owned()),
    }
}

fn normalize_path(path: &str) -> Cow<'_, str> {
    if path.contains('\\') {
        let normalized = path.replace('\\', "/");
        return Cow::Owned(
            normalized
                .strip_prefix("./")
                .unwrap_or(&normalized)
                .to_owned(),
        );
    }
    Cow::Borrowed(path.strip_prefix("./").unwrap_or(path))
}

fn js_whitespace(character: char) -> bool {
    matches!(character, '\u{9}'..='\u{d}' | '\u{20}' | '\u{a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' |
        '\u{3000}' | '\u{feff}')
}
