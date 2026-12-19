use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::Path;

const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DetectedWorkspaces {
    pub(crate) js_ts: Vec<String>,
    pub(crate) cargo: Vec<String>,
    pub(crate) excludes: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceSelection {
    pub(crate) include: Vec<String>,
    pub(crate) exclude: Vec<String>,
    pub(crate) has_cargo: bool,
}

enum WorkspaceEntry {
    Include(String),
    Exclude(String),
}

pub(crate) fn detect(root: &Path) -> DetectedWorkspaces {
    let mut js_ts = BTreeSet::new();
    let mut excludes = BTreeSet::new();
    for entry in parse_package_json_workspaces(root)
        .into_iter()
        .chain(parse_pnpm_workspace_yaml(root))
    {
        match entry {
            WorkspaceEntry::Include(pattern) => {
                js_ts.insert(pattern);
            }
            WorkspaceEntry::Exclude(pattern) => {
                excludes.insert(pattern);
            }
        }
    }
    let mut cargo = BTreeSet::new();
    for entry in parse_cargo_workspace_members(root) {
        match entry {
            WorkspaceEntry::Include(pattern) => {
                cargo.insert(pattern);
            }
            WorkspaceEntry::Exclude(pattern) => {
                excludes.insert(pattern);
            }
        }
    }
    DetectedWorkspaces {
        js_ts: js_ts.into_iter().collect(),
        cargo: cargo.into_iter().collect(),
        excludes: excludes.into_iter().collect(),
    }
}

fn workspace_exclude_globs(excludes: &[String]) -> Vec<String> {
    let mut globs = Vec::new();
    for pattern in excludes {
        let base = strip_recursive_suffix(pattern);
        push_unique(&mut globs, format!("{base}/**"));
    }
    globs
}

/// Build `include` and workspace `exclude` globs for `init` (`init --polyglot` /
/// `init --preset` / `init --force`). Keeps JS/TS/Python baseline globs when no
/// JS/TS workspace manifest is declared (even if Cargo workspaces exist), derives
/// monorepo globs from `package.json`, `pnpm-workspace.yaml`, or `Cargo.toml`,
/// and preserves negative workspace entries as `exclude` globs.
pub(crate) fn init_workspace_selection(root: &Path, polyglot: bool) -> WorkspaceSelection {
    let workspaces = detect(root);
    let has_root_src = root.join("src").is_dir();
    let exclude = workspace_exclude_globs(&workspaces.excludes);
    let has_cargo = !workspaces.cargo.is_empty();
    let mut globs = Vec::new();

    if workspaces.js_ts.is_empty() {
        append_init_baseline_js_py(root, polyglot, &mut globs);
    } else {
        append_init_declared_js_ts(&workspaces.js_ts, has_root_src, polyglot, &mut globs);
    }

    if polyglot {
        if !workspaces.cargo.is_empty() {
            for member in &workspaces.cargo {
                let base = strip_recursive_suffix(member);
                push_unique(&mut globs, format!("{base}/**/*.rs"));
            }
        } else if workspaces.js_ts.is_empty() || root.join("crates").is_dir() {
            push_unique(&mut globs, "crates/**/*.rs".to_owned());
        }
    }

    WorkspaceSelection {
        include: globs,
        exclude,
        has_cargo,
    }
}

fn append_init_baseline_js_py(root: &Path, polyglot: bool, globs: &mut Vec<String>) {
    if polyglot {
        for ext in ["ts", "tsx", "js", "jsx", "py"] {
            push_unique(globs, format!("src/**/*.{ext}"));
        }
        push_unique(globs, "packages/*/src/**/*.{ts,tsx,mts,cts,py}".to_owned());
        push_unique(globs, "apps/*/src/**/*.{ts,tsx,mts,cts,py}".to_owned());
        push_unique(globs, "src/**/*.rs".to_owned());
    } else {
        if root.join("packages").exists() {
            push_unique(globs, "packages/*/src/**/*.ts".to_owned());
        }
        if root.join("apps").exists() {
            push_unique(globs, "apps/*/src/**/*.ts".to_owned());
        }
        push_unique(globs, "src/**/*.ts".to_owned());
    }
}

fn append_init_declared_js_ts(
    js_ts: &[String],
    has_root_src: bool,
    polyglot: bool,
    globs: &mut Vec<String>,
) {
    if has_root_src {
        if polyglot {
            for ext in ["ts", "tsx", "js", "jsx", "py", "rs"] {
                push_unique(globs, format!("src/**/*.{ext}"));
            }
        } else {
            push_unique(globs, "src/**/*.ts".to_owned());
        }
    }
    for pattern in js_ts {
        let base = strip_recursive_suffix(pattern);
        if polyglot {
            for ext in ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "py"] {
                push_unique(globs, format!("{base}/**/*.{ext}"));
            }
        } else {
            push_unique(globs, format!("{base}/**/*.ts"));
            push_unique(globs, format!("{base}/**/*.tsx"));
        }
    }
}

fn push_unique(globs: &mut Vec<String>, glob: String) {
    if !globs.contains(&glob) {
        globs.push(glob);
    }
}

/// Build `include`, workspace `exclude` globs, and Cargo presence for `setup`
/// (`setup` / `setup --polyglot`). Decouples JS/Python glob derivation from
/// Cargo workspace detection so Cargo-only workspaces keep the full baseline
/// JS/TS/Python globs alongside Cargo member Rust globs.
pub(crate) fn setup_workspace_selection(root: &Path, polyglot: bool) -> WorkspaceSelection {
    let workspaces = detect(root);
    let has_root_src = root.join("src").is_dir();
    let exclude = workspace_exclude_globs(&workspaces.excludes);
    let has_cargo = !workspaces.cargo.is_empty();
    let mut globs = Vec::new();

    if workspaces.js_ts.is_empty() {
        append_setup_baseline_js_py(root, polyglot, has_cargo && has_root_src, &mut globs);
    } else {
        append_setup_declared_js_ts(
            &workspaces.js_ts,
            has_root_src,
            polyglot,
            has_cargo,
            &mut globs,
        );
    }

    if polyglot {
        for member in &workspaces.cargo {
            let base = strip_recursive_suffix(member);
            push_unique(&mut globs, format!("{base}/**/*.rs"));
        }
        push_unique(&mut globs, "test/**/*.{ts,tsx,mts,cts,py}".to_owned());
        push_unique(&mut globs, "tests/**/*.{ts,tsx,mts,cts,py}".to_owned());
        push_unique(&mut globs, "docs/**/*.{md,mdx}".to_owned());
        push_unique(&mut globs, "migrations/**/*.{sql,ts,py}".to_owned());
    }

    WorkspaceSelection {
        include: globs,
        exclude,
        has_cargo,
    }
}

fn append_setup_baseline_js_py(
    root: &Path,
    polyglot: bool,
    include_root_rust: bool,
    globs: &mut Vec<String>,
) {
    if !polyglot {
        if root.join("packages").exists() {
            push_unique(globs, "packages/*/src/**/*.ts".to_owned());
        }
        push_unique(globs, "src/**/*.ts".to_owned());
        return;
    }
    push_unique(globs, "src/**/*.{ts,tsx,mts,cts,py}".to_owned());
    push_unique(globs, "packages/*/src/**/*.{ts,tsx,mts,cts,py}".to_owned());
    push_unique(globs, "apps/*/src/**/*.{ts,tsx,mts,cts,py}".to_owned());
    if include_root_rust {
        push_unique(globs, "src/**/*.rs".to_owned());
    }
}

fn append_setup_declared_js_ts(
    js_ts: &[String],
    has_root_src: bool,
    polyglot: bool,
    has_cargo: bool,
    globs: &mut Vec<String>,
) {
    if has_root_src {
        if polyglot {
            push_unique(globs, "src/**/*.{ts,tsx,mts,cts,py}".to_owned());
            if has_cargo {
                push_unique(globs, "src/**/*.rs".to_owned());
            }
        } else {
            push_unique(globs, "src/**/*.ts".to_owned());
        }
    }
    for pattern in js_ts {
        let base = strip_recursive_suffix(pattern);
        if polyglot {
            push_unique(globs, format!("{base}/**/*.{{ts,tsx,mts,cts,py}}"));
        } else {
            push_unique(globs, format!("{base}/**/*.ts"));
        }
    }
}

const MAX_BRACE_DEPTH: usize = 16;

enum GlobCompile {
    Pattern,
    NeverMatch,
}

/// Compile a workspace `include`/`exclude` glob into a full-path regex matching
/// normalized `/` relative paths (supporting `*`, `**`, `**/`, `?`, `[...]`,
/// `{a,b}`, and `\` escapes) aligned with `Bun.Glob` semantics.
///
/// Returns `None` only when the pattern exceeds `MAX_BRACE_DEPTH` or fails
/// regex compilation; syntactically unclosed or empty-class patterns compile
/// to a never-matching regex matching `Bun.Glob`'s `false` behavior.
pub(crate) fn compile_glob(pattern: &str) -> Option<regex::Regex> {
    let mut regex = String::from("^");
    match append_glob_regex(pattern, &mut regex, 0).ok()? {
        GlobCompile::NeverMatch => return regex::Regex::new("a^").ok(),
        GlobCompile::Pattern => {}
    }
    regex.push('$');
    regex::Regex::new(&regex).ok()
}

fn append_glob_regex(pattern: &str, out: &mut String, depth: usize) -> Result<GlobCompile, ()> {
    if depth > MAX_BRACE_DEPTH {
        return Err(());
    }
    let bytes = pattern.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => {
                if let Some(next_ch) = pattern[index + 1..].chars().next() {
                    push_escaped_regex_literal(next_ch, out);
                    index += 1 + next_ch.len_utf8();
                } else {
                    return Ok(GlobCompile::NeverMatch);
                }
            }
            b'*' => {
                if bytes.get(index + 1) == Some(&b'*') {
                    if bytes.get(index + 2) == Some(&b'/') {
                        out.push_str("(?:.*/)?");
                        index += 3;
                    } else {
                        out.push_str(".*");
                        index += 2;
                    }
                } else {
                    out.push_str("[^/]*");
                    index += 1;
                }
            }
            b'?' => {
                out.push_str("[^/]");
                index += 1;
            }
            b'[' => match append_char_class(pattern, index, out) {
                CharClassResult::Compiled(end) => index = end + 1,
                CharClassResult::NeverMatch => return Ok(GlobCompile::NeverMatch),
            },
            b'{' => {
                let Some((alternatives, end)) = split_brace_group(pattern, index)? else {
                    return Ok(GlobCompile::NeverMatch);
                };
                append_brace_alternatives(&alternatives, out, depth + 1)?;
                index = end + 1;
            }
            _ => {
                let ch = pattern[index..].chars().next().unwrap_or_default();
                push_escaped_regex_literal(ch, out);
                index += ch.len_utf8();
            }
        }
    }
    Ok(GlobCompile::Pattern)
}

fn push_escaped_regex_literal(ch: char, out: &mut String) {
    if matches!(
        ch,
        '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|' | '\\'
    ) {
        out.push('\\');
    }
    out.push(ch);
}

enum CharClassResult {
    Compiled(usize),
    NeverMatch,
}

fn append_char_class(pattern: &str, open: usize, out: &mut String) -> CharClassResult {
    let bytes = pattern.as_bytes();
    let mut cursor = open + 1;
    let negated = matches!(bytes.get(cursor), Some(b'!' | b'^'));
    if negated {
        cursor += 1;
    }
    let body_start = cursor;
    let mut chars: Vec<(char, bool)> = Vec::new();
    let mut close = None;
    let mut scan = cursor;
    while scan < bytes.len() {
        let Some(ch) = pattern[scan..].chars().next() else {
            break;
        };
        if ch == '\\' {
            let next_pos = scan + 1;
            if let Some(escaped) = pattern[next_pos..].chars().next() {
                chars.push((escaped, true));
                scan = next_pos + escaped.len_utf8();
                continue;
            }
            return CharClassResult::NeverMatch;
        }
        if ch == ']' && scan > body_start {
            close = Some(scan);
            break;
        }
        chars.push((ch, false));
        scan += ch.len_utf8();
    }
    let Some(close) = close else {
        return CharClassResult::NeverMatch;
    };
    if chars.is_empty() {
        return CharClassResult::NeverMatch;
    }

    let mut body = String::new();
    let mut i = 0;
    while i < chars.len() {
        let (ch, _) = chars[i];
        if i + 2 < chars.len() && chars[i + 1] == ('-', false) {
            let (end_ch, _) = chars[i + 2];
            if ch <= end_ch {
                push_escaped_char_class_char(ch, &mut body);
                body.push('-');
                push_escaped_char_class_char(end_ch, &mut body);
            }
            i += 3;
        } else {
            push_escaped_char_class_char(ch, &mut body);
            i += 1;
        }
    }

    if body.is_empty() {
        if negated {
            out.push_str("[\\s\\S]");
            return CharClassResult::Compiled(close);
        }
        return CharClassResult::NeverMatch;
    }

    out.push('[');
    if negated {
        out.push('^');
    }
    out.push_str(&body);
    out.push(']');
    CharClassResult::Compiled(close)
}

fn push_escaped_char_class_char(ch: char, out: &mut String) {
    if matches!(ch, '\\' | '-' | '[' | ']' | '^' | '&' | '~') {
        out.push('\\');
    }
    out.push(ch);
}

fn append_brace_alternatives(
    alternatives: &[&str],
    out: &mut String,
    depth: usize,
) -> Result<(), ()> {
    if depth > MAX_BRACE_DEPTH {
        return Err(());
    }
    let mut compiled = Vec::with_capacity(alternatives.len());
    for alt in alternatives {
        let mut branch = String::new();
        if matches!(
            append_glob_regex(alt, &mut branch, depth)?,
            GlobCompile::Pattern
        ) {
            compiled.push(branch);
        }
    }
    if compiled.is_empty() {
        out.push_str("a^");
        return Ok(());
    }
    out.push_str("(?:");
    for (idx, branch) in compiled.iter().enumerate() {
        if idx > 0 {
            out.push('|');
        }
        out.push_str(branch);
    }
    out.push(')');
    Ok(())
}

fn split_brace_group(pattern: &str, open: usize) -> Result<Option<(Vec<&str>, usize)>, ()> {
    let mut depth = 0usize;
    let mut in_class = false;
    let mut class_body_start = 0usize;
    let mut escaped = false;
    let mut start = open + 1;
    let mut alternatives = Vec::new();
    for (offset, ch) in pattern[open..].char_indices() {
        let idx = open + offset;
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if in_class {
            if ch == ']'
                && (idx > class_body_start || !has_following_unescaped_bracket(pattern, idx + 1))
            {
                in_class = false;
            }
            continue;
        }
        match ch {
            '[' => {
                in_class = true;
                class_body_start = idx + 1;
                if matches!(pattern.as_bytes().get(class_body_start), Some(b'!' | b'^')) {
                    class_body_start += 1;
                }
            }
            '{' => {
                depth += 1;
                if depth > MAX_BRACE_DEPTH + 1 {
                    return Err(());
                }
            }
            '}' => {
                depth = depth.checked_sub(1).ok_or(())?;
                if depth == 0 {
                    alternatives.push(&pattern[start..idx]);
                    return Ok(Some((alternatives, idx)));
                }
            }
            ',' if depth == 1 => {
                alternatives.push(&pattern[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    Ok(None)
}

fn has_following_unescaped_bracket(pattern: &str, from: usize) -> bool {
    let mut escaped = false;
    for ch in pattern[from..].chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            ']' => return true,
            '}' => return false,
            _ => {}
        }
    }
    false
}

fn strip_recursive_suffix(pattern: &str) -> &str {
    let trimmed = pattern.trim_end_matches('/');
    trimmed
        .strip_suffix("/**")
        .or_else(|| trimmed.strip_suffix("/*/**"))
        .unwrap_or(trimmed)
}

fn normalize_workspace_pattern(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('!') {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let normalized = normalized.trim_start_matches("./").trim_end_matches('/');
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.contains('\0')
        || normalized.contains(':')
        || normalized
            .split('/')
            .any(|segment| matches!(segment, "" | "." | ".."))
    {
        return None;
    }
    Some(normalized.to_owned())
}

fn parse_workspace_entry(raw: &str) -> Option<WorkspaceEntry> {
    let trimmed = raw.trim();
    if let Some(negated) = trimmed.strip_prefix('!') {
        normalize_workspace_pattern(negated).map(WorkspaceEntry::Exclude)
    } else {
        normalize_workspace_pattern(trimmed).map(WorkspaceEntry::Include)
    }
}

fn read_regular_manifest(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.is_symlink() || !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn parse_package_json_workspaces(root: &Path) -> Vec<WorkspaceEntry> {
    let Some(raw) = read_regular_manifest(&root.join("package.json")) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(workspaces) = parsed.get("workspaces") else {
        return Vec::new();
    };
    let items = if let Some(array) = workspaces.as_array() {
        Some(array)
    } else {
        workspaces.get("packages").and_then(Value::as_array)
    };
    items
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(parse_workspace_entry)
        .collect()
}

fn parse_yaml_entry(raw: &str) -> Option<WorkspaceEntry> {
    parse_workspace_entry(unquote_yaml_scalar(raw.trim()))
}

fn is_yaml_sequence_item(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix('-')?;
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then_some(rest)
}

fn append_flow_chunk(
    flow_buffer: &mut Option<String>,
    line: &str,
    results: &mut Vec<WorkspaceEntry>,
) {
    let clean = strip_yaml_comment(line).trim();
    if clean.is_empty() {
        return;
    }
    let Some(buf) = flow_buffer.as_mut() else {
        return;
    };
    if let Some(close_idx) = find_unquoted_close_bracket(clean) {
        if !buf.is_empty() {
            buf.push(' ');
        }
        buf.push_str(&clean[..close_idx]);
        let completed = flow_buffer.take().unwrap_or_default();
        results.extend(
            split_yaml_flow_items(&completed)
                .into_iter()
                .filter_map(parse_yaml_entry),
        );
        return;
    }
    if !buf.is_empty() {
        buf.push(' ');
    }
    buf.push_str(clean);
}

fn parse_pnpm_workspace_yaml(root: &Path) -> Vec<WorkspaceEntry> {
    let Some(raw) = read_regular_manifest(&root.join("pnpm-workspace.yaml")) else {
        return Vec::new();
    };
    let mut in_packages = false;
    let mut flow_buffer: Option<String> = None;
    let mut results = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        if flow_buffer.is_some() {
            append_flow_chunk(&mut flow_buffer, line, &mut results);
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // Accept both indented and zero-indented YAML block sequences under `packages:`.
        if in_packages && let Some(item) = is_yaml_sequence_item(trimmed) {
            if let Some(entry) = parse_yaml_entry(strip_yaml_comment(item)) {
                results.push(entry);
            }
            continue;
        }
        let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
        if indent != 0 {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("packages:") else {
            in_packages = false;
            continue;
        };
        let rest = strip_yaml_comment(rest).trim();
        let Some(after_open) = rest.strip_prefix('[') else {
            in_packages = true;
            continue;
        };
        in_packages = false;
        if let Some(close_idx) = find_unquoted_close_bracket(after_open) {
            results.extend(
                split_yaml_flow_items(&after_open[..close_idx])
                    .into_iter()
                    .filter_map(parse_yaml_entry),
            );
        } else {
            flow_buffer = Some(after_open.trim().to_owned());
        }
    }
    results
}

fn find_unquoted_close_bracket(input: &str) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            ']' if !in_single && !in_double => return Some(idx),
            _ => {}
        }
    }
    None
}

fn split_yaml_flow_items(input: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut start = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            ',' if !in_single && !in_double => {
                items.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    items.push(&input[start..]);
    items
}

fn strip_yaml_comment(input: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in input.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => return &input[..idx],
            _ => {}
        }
    }
    input
}

fn unquote_yaml_scalar(input: &str) -> &str {
    input
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| input.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(input)
}

fn parse_cargo_workspace_members(root: &Path) -> Vec<WorkspaceEntry> {
    let Some(raw) = read_regular_manifest(&root.join("Cargo.toml")) else {
        return Vec::new();
    };
    #[cfg(feature = "native-only")]
    {
        let Ok(parsed) = toml::from_str::<toml::Value>(&raw) else {
            return Vec::new();
        };
        let Some(workspace) = parsed.get("workspace") else {
            return Vec::new();
        };
        let members = workspace
            .get("members")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .filter_map(parse_workspace_entry);
        let excluded = workspace
            .get("exclude")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .filter_map(normalize_workspace_pattern)
            .map(WorkspaceEntry::Exclude);
        members.chain(excluded).collect()
    }
    #[cfg(not(feature = "native-only"))]
    {
        let _ = raw;
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_package_json_array_and_object_workspaces_without_root_src() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("package.json"),
            r#"{"name":"acme-monorepo","private":true,"workspaces":["apps/*","platform/*","!platform/legacy"]}"#,
        )
        .unwrap();

        let selection = init_workspace_selection(root, true);
        assert!(selection.include.contains(&"apps/*/**/*.ts".to_owned()));
        assert!(selection.include.contains(&"platform/*/**/*.ts".to_owned()));
        assert!(!selection.include.iter().any(|g| g.starts_with("src/")));
        assert!(!selection.include.iter().any(|g| g.contains("legacy")));
        assert_eq!(selection.exclude, vec!["platform/legacy/**".to_owned()]);

        fs::write(
            root.join("package.json"),
            r#"{"name":"acme-monorepo","workspaces":{"packages":["services/*","libs/*","!libs/deprecated"]}}"#,
        )
        .unwrap();
        let selection = init_workspace_selection(root, true);
        assert!(selection.include.contains(&"services/*/**/*.ts".to_owned()));
        assert!(selection.include.contains(&"libs/*/**/*.ts".to_owned()));
        assert!(!selection.include.iter().any(|g| g.starts_with("src/")));
        assert_eq!(selection.exclude, vec!["libs/deprecated/**".to_owned()]);
    }

    #[test]
    fn detects_pnpm_workspace_yaml_indented_unindented_and_cargo_members() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("pnpm-workspace.yaml"),
            "packages:\n- 'packages/*'\n- \"modules/*\" # active modules\n- '!modules/ignored'\ncatalog:\n  ts: 5.9.3\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\", \"tools/cli\"]\nexclude = [\"crates/experimental\"]\n",
        )
        .unwrap();

        let detected = detect(root);
        assert_eq!(detected.js_ts, vec!["modules/*", "packages/*"]);
        #[cfg(feature = "native-only")]
        {
            assert_eq!(detected.cargo, vec!["crates/*", "tools/cli"]);
            assert_eq!(
                detected.excludes,
                vec!["crates/experimental", "modules/ignored"]
            );
        }

        let selection = init_workspace_selection(root, true);
        assert!(selection.include.contains(&"packages/*/**/*.ts".to_owned()));
        assert!(selection.include.contains(&"modules/*/**/*.ts".to_owned()));
        assert!(selection.exclude.contains(&"modules/ignored/**".to_owned()));
        #[cfg(feature = "native-only")]
        {
            assert!(selection.has_cargo);
            assert!(selection.include.contains(&"crates/*/**/*.rs".to_owned()));
            assert!(selection.include.contains(&"tools/cli/**/*.rs".to_owned()));
            assert!(
                selection
                    .exclude
                    .contains(&"crates/experimental/**".to_owned())
            );
        }
    }

    #[test]
    fn detects_pnpm_workspace_flow_sequence_with_quoted_commas() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("pnpm-workspace.yaml"),
            "packages: ['{apps,libs}/*', \"!libs/deprecated\"] # inline flow\n",
        )
        .unwrap();

        let detected = detect(root);
        assert_eq!(detected.js_ts, vec!["{apps,libs}/*"]);
        assert_eq!(detected.excludes, vec!["libs/deprecated"]);
    }

    #[test]
    fn detects_pnpm_workspace_multiline_flow_sequence_and_root_cargo_package() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("pnpm-workspace.yaml"),
            "packages: [\n  'apps/*', # web apps\n  '{libs,tools}/*',\n  \"!libs/legacy\"\n]\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"acme\"\nversion = \"0.1.0\"\n\n[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();

        let detected = detect(root);
        assert_eq!(detected.js_ts, vec!["apps/*", "{libs,tools}/*"]);
        assert!(detected.excludes.contains(&"libs/legacy".to_owned()));

        let setup_sel = setup_workspace_selection(root, true);
        #[cfg(feature = "native-only")]
        {
            assert!(setup_sel.has_cargo);
            assert!(setup_sel.include.contains(&"src/**/*.rs".to_owned()));
            assert!(setup_sel.include.contains(&"crates/*/**/*.rs".to_owned()));
        }
    }

    #[test]
    fn falls_back_to_src_defaults_when_no_workspaces_exist() {
        let dir = tempfile::tempdir().unwrap();
        let selection = init_workspace_selection(dir.path(), true);
        assert!(selection.include.contains(&"src/**/*.ts".to_owned()));
        assert!(selection.include.contains(&"crates/**/*.rs".to_owned()));
        assert!(selection.exclude.is_empty());
        assert!(!selection.has_cargo);
    }

    #[test]
    fn cargo_only_mixed_monorepo_preserves_baseline_js_py_globs_alongside_cargo_rust() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("apps/web/src")).unwrap();
        fs::create_dir_all(root.join("packages/lib/src")).unwrap();
        fs::create_dir_all(root.join("crates/core/src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"crates/experimental\"]\n",
        )
        .unwrap();
        fs::write(root.join("apps/web/src/api.ts"), "export const api = 1;\n").unwrap();
        fs::write(
            root.join("packages/lib/src/user.ts"),
            "export const user = 1;\n",
        )
        .unwrap();
        fs::write(
            root.join("packages/lib/src/feature.py"),
            "def feature() -> int:\n    return 1\n",
        )
        .unwrap();
        fs::write(root.join("crates/core/src/lib.rs"), "pub fn core() {}\n").unwrap();

        let expected_files = [
            "apps/web/src/api.ts",
            "packages/lib/src/user.ts",
            "packages/lib/src/feature.py",
            "crates/core/src/lib.rs",
        ];

        for selection in [
            init_workspace_selection(root, true),
            setup_workspace_selection(root, true),
        ] {
            let includes: Vec<_> = selection
                .include
                .iter()
                .map(|g| compile_glob(g).expect("valid include glob"))
                .collect();
            let excludes: Vec<_> = selection
                .exclude
                .iter()
                .map(|g| compile_glob(g).expect("valid exclude glob"))
                .collect();
            #[cfg(feature = "native-only")]
            {
                assert!(selection.has_cargo);
                assert!(selection.include.contains(&"crates/*/**/*.rs".to_owned()));
                assert!(
                    selection
                        .exclude
                        .contains(&"crates/experimental/**".to_owned())
                );
                assert!(
                    excludes
                        .iter()
                        .any(|re| re.is_match("crates/experimental/src/lib.rs"))
                );
            }
            for file in expected_files {
                #[cfg(not(feature = "native-only"))]
                if file.ends_with(".rs") {
                    continue;
                }
                assert!(
                    includes.iter().any(|re| re.is_match(file)),
                    "missing include match for {file} in {:?}",
                    selection.include
                );
                assert!(
                    !excludes.iter().any(|re| re.is_match(file)),
                    "unexpected exclude match for {file} in {:?}",
                    selection.exclude
                );
            }
        }

        // Non-polyglot setup on Cargo-only monorepo keeps baseline packages/src TS globs.
        let v1_setup = setup_workspace_selection(root, false);
        assert_eq!(
            v1_setup.include,
            vec![
                "packages/*/src/**/*.ts".to_owned(),
                "src/**/*.ts".to_owned()
            ]
        );
    }

    #[test]
    fn compile_glob_matches_bun_glob_character_classes_escapes_and_depth_bounds() {
        let include = compile_glob("packages/[ab]/src/**/*.{ts,tsx}").unwrap();
        assert!(include.is_match("packages/a/src/index.ts"));
        assert!(include.is_match("packages/b/src/nested/view.tsx"));
        assert!(!include.is_match("packages/c/src/index.ts"));
        assert!(!include.is_match("packages/[ab]/src/index.ts"));

        // Leading hyphen inside negated class is literal `-`, never a `/-z` range.
        let leading_dash = compile_glob("crates/[!-z]*/**").unwrap();
        assert!(leading_dash.is_match("crates/core/src/lib.rs"));
        assert!(leading_dash.is_match("crates/alpha/src/lib.rs"));
        assert!(!leading_dash.is_match("crates/-keep/src/lib.rs"));
        assert!(!leading_dash.is_match("crates/z-keep/src/lib.rs"));

        // Trailing hyphen is literal `-`.
        let trailing_dash = compile_glob("packages/[a-]/src/*.ts").unwrap();
        assert!(trailing_dash.is_match("packages/a/src/x.ts"));
        assert!(trailing_dash.is_match("packages/-/src/x.ts"));
        assert!(!trailing_dash.is_match("packages/b/src/x.ts"));

        // Leading `]` inside class is literal `]`.
        let leading_close = compile_glob("packages/[]a]/src/*.ts").unwrap();
        assert!(leading_close.is_match("packages/]/src/x.ts"));
        assert!(leading_close.is_match("packages/a/src/x.ts"));
        let negated_close = compile_glob("packages/[!]]/src/*.ts").unwrap();
        assert!(!negated_close.is_match("packages/]/src/x.ts"));
        assert!(negated_close.is_match("packages/a/src/x.ts"));

        // `[!a]`, `[^a]`, and `[.-0]` match Bun.Glob's character-class behavior on `/`.
        let negated_bang = compile_glob("packages/[!a]/src/*.ts").unwrap();
        let negated_caret = compile_glob("packages/[^a]/src/*.ts").unwrap();
        assert!(negated_bang.is_match("packages/b/src/app.ts"));
        assert!(!negated_bang.is_match("packages/a/src/app.ts"));
        assert!(negated_bang.is_match("packages///src/app.ts"));
        assert!(negated_caret.is_match("packages///src/app.ts"));
        let dot_to_zero = compile_glob("packages/[.-0]/src/*.ts").unwrap();
        assert!(dot_to_zero.is_match("packages/./src/x.ts"));
        assert!(dot_to_zero.is_match("packages///src/x.ts"));
        assert!(dot_to_zero.is_match("packages/0/src/x.ts"));

        // Ranges, reversed ranges, and escapes match Bun.Glob.
        let range = compile_glob("packages/[a-c]/src/?.ts").unwrap();
        assert!(range.is_match("packages/b/src/x.ts"));
        assert!(!range.is_match("packages/d/src/x.ts"));
        assert!(!range.is_match("packages/b/src/xy.ts"));

        let reversed = compile_glob("packages/[z-a]/src/*.ts").unwrap();
        assert!(!reversed.is_match("packages/a/src/x.ts"));
        assert!(!reversed.is_match("packages/m/src/x.ts"));

        let reversed_then_char = compile_glob("packages/[a--c]/src/*.ts").unwrap();
        assert!(reversed_then_char.is_match("packages/c/src/x.ts"));
        assert!(!reversed_then_char.is_match("packages/a/src/x.ts"));
        assert!(!reversed_then_char.is_match("packages/-/src/x.ts"));

        let escaped_star = compile_glob(r"packages/a\*b/src/*.ts").unwrap();
        assert!(escaped_star.is_match("packages/a*b/src/x.ts"));
        assert!(!escaped_star.is_match("packages/axb/src/x.ts"));

        let escaped_bracket = compile_glob(r"packages/[a\]b]/src/*.ts").unwrap();
        assert!(escaped_bracket.is_match("packages/]/src/x.ts"));
        assert!(escaped_bracket.is_match("packages/b/src/x.ts"));

        // Brace groups containing character classes, including leading `]` with comma and empty classes.
        let brace_with_class = compile_glob("packages/{[a,b],core}/src/*.ts").unwrap();
        assert!(brace_with_class.is_match("packages/a/src/index.ts"));
        assert!(brace_with_class.is_match("packages/,/src/index.ts"));
        assert!(brace_with_class.is_match("packages/core/src/index.ts"));

        let brace_leading_close_comma = compile_glob("packages/{[]a,b],core}/**/*.ts").unwrap();
        for path in [
            "packages/]/src/x.ts",
            "packages/a/src/x.ts",
            "packages/,/src/x.ts",
            "packages/b/src/x.ts",
            "packages/core/src/x.ts",
        ] {
            assert!(
                brace_leading_close_comma.is_match(path),
                "expected match for {path}"
            );
        }

        let brace_empty_followed_by_class = compile_glob("packages/{a,[]}/[b]").unwrap();
        assert!(brace_empty_followed_by_class.is_match("packages/a/b"));
        assert!(!brace_empty_followed_by_class.is_match("packages/[]/b"));
        for pat in [
            "packages/{a,[]}/src/*.ts",
            "packages/{[],a}/src/*.ts",
            "packages/{a,[!]}/src/*.ts",
            "packages/{a,[^]}/src/*.ts",
            "packages/{a,[z-a]}/src/*.ts",
        ] {
            let re = compile_glob(pat).unwrap();
            assert!(
                re.is_match("packages/a/src/x.ts"),
                "valid sibling branch must survive in {pat}"
            );
        }

        // Unclosed brackets/braces, trailing escape, and empty classes match nothing (identical to Bun.Glob).
        for never in [
            "packages/[unclosed/src/*.ts",
            "packages/{unclosed/src/*.ts",
            "packages/[]/src/*.ts",
            "packages/[!]/src/*.ts",
            r"packages/a\",
        ] {
            let re = compile_glob(never).unwrap();
            assert!(!re.is_match("packages/[unclosed/src/x.ts"));
            assert!(!re.is_match("packages/{unclosed/src/x.ts"));
            assert!(!re.is_match("packages/a/src/x.ts"));
            assert!(!re.is_match(r"packages/a\"));
        }

        // Deeply nested braces fail closed (`None`) without stack overflow or panic.
        let deep = format!(
            "{}a{}",
            "{".repeat(MAX_BRACE_DEPTH + 4),
            "}".repeat(MAX_BRACE_DEPTH + 4)
        );
        assert!(compile_glob(&deep).is_none());
    }
}
