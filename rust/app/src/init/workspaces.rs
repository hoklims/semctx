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
    pub(crate) has_cargo_package: bool,
    pub(crate) cargo_diagnostics: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceSelection {
    pub(crate) include: Vec<String>,
    pub(crate) exclude: Vec<String>,
    pub(crate) has_cargo: bool,
    pub(crate) cargo_diagnostics: Vec<String>,
}

enum WorkspaceEntry {
    Include(String),
    Exclude(String),
}

#[derive(Default)]
struct CargoManifestSummary {
    entries: Vec<WorkspaceEntry>,
    has_package: bool,
    diagnostics: Vec<String>,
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
    let cargo_summary = parse_cargo_workspace_members(root);
    let mut cargo = BTreeSet::new();
    for entry in cargo_summary.entries {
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
        has_cargo_package: cargo_summary.has_package,
        cargo_diagnostics: cargo_summary.diagnostics,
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
    let has_cargo = !workspaces.cargo.is_empty() || workspaces.has_cargo_package;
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
        } else if !workspaces.has_cargo_package
            && (workspaces.js_ts.is_empty() || root.join("crates").is_dir())
        {
            push_unique(&mut globs, "crates/**/*.rs".to_owned());
        } else if root.join("crates").is_dir() {
            push_unique(&mut globs, "crates/**/*.rs".to_owned());
        }
    }

    WorkspaceSelection {
        include: globs,
        exclude,
        has_cargo,
        cargo_diagnostics: workspaces.cargo_diagnostics,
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
    let has_cargo = !workspaces.cargo.is_empty() || workspaces.has_cargo_package;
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
        cargo_diagnostics: workspaces.cargo_diagnostics,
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

const MAX_BRACE_GROUPS: usize = 2;
const MAX_BRACE_BRANCH_PRODUCT: usize = 16;

/// Compile a workspace `include`/`exclude` glob into a full-path regex matching
/// normalized `/` relative paths for the deterministic glob subset that matches
/// `Bun.Glob` identically without backtracking or parser quirks:
/// - literal path characters (no leading `!`, `\\`, `[`, `]`)
/// - single-segment `*` and `?`
/// - standalone `**` segments (`**/`, trailing `/**`, or exact `**`, matching `\n`)
/// - up to 2 flat single-segment literal brace alternations `{a,b}` with cumulative
///   branch product <= 16 (conservatively below `Bun.Glob` 1.4.3's 10,000-branch cap)
///
/// Any pattern outside this provably equivalent subset (character classes `[...]`,
/// leading `!`, escapes `\\`, >2 brace groups or >16 cumulative brace branches,
/// nested/unclosed braces, or mid-segment `**`) returns `None` so
/// `setup --polyglot --dry-run` fails closed instead of producing a divergent preview.
pub(crate) fn compile_glob(pattern: &str) -> Option<regex::Regex> {
    if pattern.is_empty()
        || pattern.starts_with('!')
        || pattern.contains('[')
        || pattern.contains(']')
        || pattern.contains('\\')
    {
        return None;
    }
    let bytes = pattern.as_bytes();
    let mut regex = String::from("(?s)^");
    let mut index = 0;
    let mut brace_groups = 0usize;
    let mut brace_product = 1usize;
    while index < bytes.len() {
        match bytes[index] {
            b'*' => {
                if bytes.get(index + 1) == Some(&b'*') {
                    let preceded_by_boundary = index == 0 || bytes[index - 1] == b'/';
                    let after = bytes.get(index + 2).copied();
                    if !preceded_by_boundary || !matches!(after, None | Some(b'/')) {
                        return None;
                    }
                    if after == Some(b'/') {
                        regex.push_str("(?:.*/)?");
                        index += 3;
                    } else {
                        regex.push_str(".*");
                        index += 2;
                    }
                } else {
                    regex.push_str("[^/]*");
                    index += 1;
                }
            }
            b'?' => {
                regex.push_str("[^/]");
                index += 1;
            }
            b'{' => {
                brace_groups += 1;
                if brace_groups > MAX_BRACE_GROUPS {
                    return None;
                }
                let close = pattern[index + 1..].find('}')? + index + 1;
                let inner = &pattern[index + 1..close];
                if inner.is_empty()
                    || inner
                        .chars()
                        .any(|ch| matches!(ch, '{' | '}' | '*' | '?' | '/'))
                {
                    return None;
                }
                let alt_count = inner.split(',').count();
                brace_product = brace_product.saturating_mul(alt_count);
                if brace_product > MAX_BRACE_BRANCH_PRODUCT {
                    return None;
                }
                regex.push_str("(?:");
                for (alt_idx, alt) in inner.split(',').enumerate() {
                    if alt_idx > 0 {
                        regex.push('|');
                    }
                    for ch in alt.chars() {
                        push_escaped_regex_literal(ch, &mut regex);
                    }
                }
                regex.push(')');
                index = close + 1;
            }
            b'}' => return None,
            _ => {
                let ch = pattern[index..].chars().next()?;
                push_escaped_regex_literal(ch, &mut regex);
                index += ch.len_utf8();
            }
        }
    }
    regex.push('$');
    regex::Regex::new(&regex).ok()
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

fn read_manifest_checked(path: &Path) -> Result<Option<String>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("unable to inspect manifest: {error}")),
    };
    if meta.is_symlink() || !meta.is_file() {
        return Err("manifest must be a regular file".to_owned());
    }
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err("manifest exceeds size limit".to_owned());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|error| format!("unable to read manifest: {error}"))?
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("unable to read manifest: {error}"))?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("manifest exceeds size limit".to_owned());
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "manifest is not valid UTF-8".to_owned())
}

fn parse_cargo_workspace_members(root: &Path) -> CargoManifestSummary {
    let mut summary = CargoManifestSummary::default();
    let raw = match read_manifest_checked(&root.join("Cargo.toml")) {
        Ok(Some(raw)) => raw,
        Ok(None) => return summary,
        Err(error) => {
            summary.diagnostics.push(format!("Cargo.toml: {error}"));
            return summary;
        }
    };
    #[cfg(feature = "native-only")]
    {
        let parsed = match toml::from_str::<toml::Value>(&raw) {
            Ok(parsed) => parsed,
            Err(error) => {
                summary
                    .diagnostics
                    .push(format!("malformed Cargo.toml: {error}"));
                return summary;
            }
        };
        summary.has_package = parsed
            .get("package")
            .and_then(toml::Value::as_table)
            .is_some();
        let Some(workspace) = parsed.get("workspace") else {
            return summary;
        };
        if let Some(members) = workspace.get("members") {
            match members.as_array() {
                Some(items) => {
                    for item in items {
                        let Some(raw_member) = item.as_str() else {
                            summary
                                .diagnostics
                                .push("Cargo.toml workspace.members entry must be a string".to_owned());
                            continue;
                        };
                        match parse_workspace_entry(raw_member) {
                            Some(entry) => summary.entries.push(entry),
                            None => summary.diagnostics.push(format!(
                                "invalid or escaping Cargo.toml workspace member: {raw_member}"
                            )),
                        }
                    }
                }
                None => summary
                    .diagnostics
                    .push("Cargo.toml workspace.members must be an array".to_owned()),
            }
        }
        if let Some(excluded) = workspace.get("exclude") {
            match excluded.as_array() {
                Some(items) => {
                    for item in items {
                        let Some(raw_exclude) = item.as_str() else {
                            summary
                                .diagnostics
                                .push("Cargo.toml workspace.exclude entry must be a string".to_owned());
                            continue;
                        };
                        match normalize_workspace_pattern(raw_exclude) {
                            Some(pattern) => summary.entries.push(WorkspaceEntry::Exclude(pattern)),
                            None => summary.diagnostics.push(format!(
                                "invalid or escaping Cargo.toml workspace exclude: {raw_exclude}"
                            )),
                        }
                    }
                }
                None => summary
                    .diagnostics
                    .push("Cargo.toml workspace.exclude must be an array".to_owned()),
            }
        }
        summary
    }
    #[cfg(not(feature = "native-only"))]
    {
        let _ = raw;
        summary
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
    fn compile_glob_admits_exact_bun_subset_and_declines_exotic_syntax_fail_closed() {
        // Admitted deterministic subset matches Bun.Glob identically.
        let polyglot = compile_glob("packages/*/src/**/*.{ts,tsx,mts,cts,py}").unwrap();
        assert!(polyglot.is_match("packages/lib/src/user.ts"));
        assert!(polyglot.is_match("packages/lib/src/nested/feature.py"));
        assert!(!polyglot.is_match("packages/a/b/src/user.ts"));

        let double_star_mid = compile_glob("a/**/b").unwrap();
        assert!(double_star_mid.is_match("a/b"));
        assert!(double_star_mid.is_match("a/x/b"));
        assert!(double_star_mid.is_match("a/x/y/b"));

        let double_star_end = compile_glob("crates/experimental/**").unwrap();
        assert!(double_star_end.is_match("crates/experimental/src/lib.rs"));
        assert!(double_star_end.is_match("crates/experimental/a\nb.rs"));
        assert!(!double_star_end.is_match("crates/experimental"));

        let two_braces_within_budget =
            compile_glob("{apps,packages}/*/src/**/*.{ts,tsx,mts,cts,py}").unwrap();
        assert!(two_braces_within_budget.is_match("apps/web/src/api.ts"));
        assert!(two_braces_within_budget.is_match("packages/lib/src/feature.py"));

        // Exceeding MAX_BRACE_GROUPS (2) or MAX_BRACE_BRANCH_PRODUCT (16) fails closed
        // well below Bun.Glob 1.4.3's 10,000-branch exploration ceiling.
        let bun_branch_cap_counterexample = format!("crates/{}/**/*.rs", "{a,aa,aaa}".repeat(9));
        assert!(compile_glob(&bun_branch_cap_counterexample).is_none());
        let three_braces = "{a,b}/{c,d}/{e,f}/file.ts";
        assert!(compile_glob(three_braces).is_none());
        let seventeen_alts = format!(
            "src/*.{{{}}}",
            (0..17)
                .map(|i| format!("e{i}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(compile_glob(&seventeen_alts).is_none());
        let two_braces_product_20 = "{a,b,c,d}/*/src/**/*.{ts,tsx,mts,cts,py}";
        assert!(compile_glob(two_braces_product_20).is_none());

        let single_char = compile_glob("packages/?/src/a+b(1).ts").unwrap();
        assert!(single_char.is_match("packages/x/src/a+b(1).ts"));
        assert!(!single_char.is_match("packages/xy/src/a+b(1).ts"));
        assert!(!single_char.is_match("packages///src/a+b(1).ts"));

        let brace_empty_alt = compile_glob("a/{foo,}/b").unwrap();
        assert!(brace_empty_alt.is_match("a/foo/b"));
        assert!(brace_empty_alt.is_match("a//b"));
        assert!(!brace_empty_alt.is_match("a/b"));

        // Unsupported / quirk-prone constructs fail closed (`None`) instead of diverging.
        for declined in [
            "",
            "!foo/src/*.ts",
            "!!foo/src/*.ts",
            "crates/[!-z]*/**",
            "crates/*[!a]*src/**",
            "packages/[ab]/src/*.ts",
            "packages/{a,[]}/[b]",
            "packages/[unclosed/src/*.ts",
            "packages/{unclosed/src/*.ts",
            "packages/stray}/src/*.ts",
            "packages/{}/src/*.ts",
            "packages/{a,{b,c}}/src/*.ts",
            "packages/{a/b,c}/src/*.ts",
            "packages/{*,a}/src/*.ts",
            "packages/a**b/src/*.ts",
            "packages/***/src/*.ts",
            r"packages/a\*b/src/*.ts",
            r"packages/a\",
        ] {
            assert!(
                compile_glob(declined).is_none(),
                "expected fail-closed None for unsupported glob {declined:?}"
            );
        }
    }

    #[cfg(feature = "native-only")]
    #[test]
    fn reports_malformed_and_escaping_cargo_manifests_and_detects_single_crate_package() {
        let malformed = tempfile::tempdir().unwrap();
        fs::write(malformed.path().join("Cargo.toml"), "[package\nname =").unwrap();
        let detected = detect(malformed.path());
        assert!(!detected.has_cargo_package);
        assert!(
            detected
                .cargo_diagnostics
                .iter()
                .any(|diag| diag.contains("malformed Cargo.toml")),
            "{:?}",
            detected.cargo_diagnostics
        );

        let escaping = tempfile::tempdir().unwrap();
        fs::write(
            escaping.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\", \"../outside\"]\nexclude = [\"/abs\"]\n",
        )
        .unwrap();
        let esc = init_workspace_selection(escaping.path(), true);
        assert!(
            esc.cargo_diagnostics
                .iter()
                .any(|diag| diag.contains("../outside")),
            "{:?}",
            esc.cargo_diagnostics
        );
        assert!(
            esc.cargo_diagnostics
                .iter()
                .any(|diag| diag.contains("/abs")),
            "{:?}",
            esc.cargo_diagnostics
        );

        let single = tempfile::tempdir().unwrap();
        fs::create_dir_all(single.path().join("src")).unwrap();
        fs::write(
            single.path().join("Cargo.toml"),
            "[package]\nname = \"solo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let solo_init = init_workspace_selection(single.path(), true);
        assert!(solo_init.has_cargo);
        assert!(solo_init.cargo_diagnostics.is_empty());
        assert!(solo_init.include.contains(&"src/**/*.rs".to_owned()));
        assert!(!solo_init.include.contains(&"crates/**/*.rs".to_owned()));
        let solo_setup = setup_workspace_selection(single.path(), true);
        assert!(solo_setup.has_cargo);
        assert!(solo_setup.cargo_diagnostics.is_empty());
        assert!(solo_setup.include.contains(&"src/**/*.rs".to_owned()));
    }
}
