const IGNORE_CHILDREN: &str = ".semctx/*";
const TRACK_SEMANTIC: &str = "!.semctx/semantic/";
const TRACK_SEMANTIC_DESCENDANTS: &str = "!.semctx/semantic/**";
const TRACK_CONFIG: &str = "!.semctx/config.json";
const IGNORE_SEMANTIC_CHILDREN: &str = ".semctx/semantic/*";
const TRACK_PROJECT: &str = "!.semctx/semantic/project/";
const TRACK_PROJECT_DESCENDANTS: &str = "!.semctx/semantic/project/**";

const PROJECT_ONLY_POLICY: &[&str] = &[
    IGNORE_CHILDREN,
    TRACK_SEMANTIC,
    IGNORE_SEMANTIC_CHILDREN,
    TRACK_PROJECT,
    TRACK_PROJECT_DESCENDANTS,
    TRACK_CONFIG,
];
const BROAD_POLICY: &[&str] = &[
    IGNORE_CHILDREN,
    TRACK_SEMANTIC,
    TRACK_SEMANTIC_DESCENDANTS,
    TRACK_CONFIG,
];

fn managed(line: &str) -> bool {
    PROJECT_ONLY_POLICY.contains(&line)
        || matches!(line, TRACK_SEMANTIC_DESCENDANTS | ".semctx" | ".semctx/")
}

fn trim(line: &str) -> &str {
    line.trim_matches(|character| {
        matches!(
            character,
            '\u{0009}'..='\u{000D}'
                | '\u{0020}'
                | '\u{00A0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
        )
    })
}

fn strip_cr(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

fn split_lines(original: &str) -> Vec<&str> {
    if original.is_empty() {
        return Vec::new();
    }
    let mut split = original.trim_end_matches('\n').split('\n').peekable();
    let mut lines = Vec::new();
    while let Some(line) = split.next() {
        lines.push(if split.peek().is_some() {
            strip_cr(line)
        } else {
            line
        });
    }
    lines
}

fn policy_variant(recognized: &[&str], effective: &[&str]) -> &'static [&'static str] {
    let rules = if effective.iter().any(|rule| {
        matches!(
            *rule,
            TRACK_SEMANTIC
                | IGNORE_SEMANTIC_CHILDREN
                | TRACK_SEMANTIC_DESCENDANTS
                | TRACK_PROJECT
                | TRACK_PROJECT_DESCENDANTS
        )
    }) {
        effective
    } else {
        recognized
    };
    if rules
        .iter()
        .rposition(|rule| *rule == IGNORE_SEMANTIC_CHILDREN)
        > rules
            .iter()
            .rposition(|rule| *rule == TRACK_SEMANTIC_DESCENDANTS)
    {
        PROJECT_ONLY_POLICY
    } else {
        BROAD_POLICY
    }
}

fn effective_policy(
    lines: &[&str],
    trimmed: &[&str],
    recognized: &[&str],
    policy: &[&str],
) -> bool {
    let foreign = |line: &&str| !line.is_empty() && !line.starts_with('#') && !managed(line);
    lines
        .iter()
        .zip(trimmed)
        .all(|(line, trimmed)| !managed(trimmed) || strip_cr(line) == *trimmed)
        && trimmed.iter().position(|line| managed(line)) > trimmed.iter().rposition(foreign)
        && recognized.len() == policy.len()
        && recognized
            .iter()
            .filter(|rule| **rule != TRACK_CONFIG)
            .eq(policy.iter().filter(|rule| **rule != TRACK_CONFIG))
        && recognized.iter().position(|line| *line == TRACK_CONFIG)
            > recognized.iter().position(|line| *line == IGNORE_CHILDREN)
}

/// Returns `true` when `.gitignore` already contains an active rule ignoring the
/// entire `.semctx` directory (`.semctx` or `.semctx/`) with no `!.semctx/`
/// negation rules. Callers that respect a team's opt-out ignore policy use this
/// to avoid deleting `.semctx/` and rewriting `.gitignore`.
pub(crate) fn has_ignore_all_semctx(original: &str) -> bool {
    let lines = split_lines(original);
    let mut ignores_all = false;
    for line in lines {
        let rule = strip_cr(line).trim_end_matches(' ');
        if matches!(rule, ".semctx" | ".semctx/") {
            ignores_all = true;
        } else if rule.starts_with("!.semctx/") {
            return false;
        }
    }
    ignores_all
}

/// Compute updated `.gitignore` contents while preserving an existing deliberate
/// ignore-all `.semctx/` rule untouched.
pub(crate) fn compute_gitignore_preserving_ignore_all(original: &str) -> (String, bool) {
    if has_ignore_all_semctx(original) {
        return (original.to_owned(), false);
    }
    compute_gitignore(original)
}

pub(crate) fn compute_gitignore(original: &str) -> (String, bool) {
    let lines = split_lines(original);
    let trimmed: Vec<_> = lines.iter().map(|line| trim(line)).collect();
    let recognized: Vec<_> = trimmed
        .iter()
        .copied()
        .filter(|line| managed(line))
        .collect();
    let effective: Vec<_> = lines
        .iter()
        .map(|line| strip_cr(line).trim_end_matches(' '))
        .filter(|line| managed(line))
        .collect();
    let policy = policy_variant(&recognized, &effective);

    let normalized = if original.is_empty() {
        String::new()
    } else {
        format!("{}\n", original.trim_end_matches('\n'))
    };
    if effective_policy(&lines, &trimmed, &recognized, policy) {
        let changed = normalized != original;
        return (normalized, changed);
    }
    let mut retained: Vec<_> = lines
        .into_iter()
        .zip(trimmed)
        .filter_map(|(line, trimmed)| (!managed(trimmed)).then_some(line))
        .collect();
    retained.extend_from_slice(policy);
    let content = format!("{}\n", retained.join("\n"));
    let changed = content != normalized;
    (content, changed)
}
