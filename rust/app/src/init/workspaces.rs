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

impl DetectedWorkspaces {
    pub(crate) fn is_empty(&self) -> bool {
        self.js_ts.is_empty() && self.cargo.is_empty()
    }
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
/// `init --preset` / `init --force`). Preserves existing defaults when no
/// workspace manifests are present or when `src/` exists, derives valid monorepo
/// globs from `package.json`, `pnpm-workspace.yaml`, or `Cargo.toml`, and
/// preserves negative workspace entries as `exclude` globs.
pub(crate) fn init_workspace_selection(root: &Path, polyglot: bool) -> WorkspaceSelection {
    let workspaces = detect(root);
    let has_root_src = root.join("src").is_dir();
    let exclude = workspace_exclude_globs(&workspaces.excludes);
    let has_cargo = !workspaces.cargo.is_empty();
    if workspaces.is_empty() {
        let include = if polyglot {
            vec![
                "src/**/*.ts".to_owned(),
                "src/**/*.tsx".to_owned(),
                "src/**/*.js".to_owned(),
                "src/**/*.jsx".to_owned(),
                "src/**/*.py".to_owned(),
                "src/**/*.rs".to_owned(),
                "crates/**/*.rs".to_owned(),
            ]
        } else {
            vec!["src/**/*.ts".to_owned()]
        };
        return WorkspaceSelection {
            include,
            exclude,
            has_cargo,
        };
    }

    let mut globs = Vec::new();

    if has_root_src {
        if polyglot {
            for ext in ["ts", "tsx", "js", "jsx", "py", "rs"] {
                push_unique(&mut globs, format!("src/**/*.{ext}"));
            }
        } else {
            push_unique(&mut globs, "src/**/*.ts".to_owned());
        }
    }

    for pattern in &workspaces.js_ts {
        let base = strip_recursive_suffix(pattern);
        if polyglot {
            for ext in ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"] {
                push_unique(&mut globs, format!("{base}/**/*.{ext}"));
            }
        } else {
            push_unique(&mut globs, format!("{base}/**/*.ts"));
            push_unique(&mut globs, format!("{base}/**/*.tsx"));
        }
    }

    if polyglot {
        for member in &workspaces.cargo {
            let base = strip_recursive_suffix(member);
            push_unique(&mut globs, format!("{base}/**/*.rs"));
        }
        if workspaces.cargo.is_empty() && root.join("crates").is_dir() {
            push_unique(&mut globs, "crates/**/*.rs".to_owned());
        }
    }

    if globs.is_empty() {
        if polyglot {
            for ext in ["ts", "tsx", "js", "jsx", "py", "rs"] {
                push_unique(&mut globs, format!("src/**/*.{ext}"));
            }
            push_unique(&mut globs, "crates/**/*.rs".to_owned());
        } else {
            push_unique(&mut globs, "src/**/*.ts".to_owned());
        }
    }

    WorkspaceSelection {
        include: globs,
        exclude,
        has_cargo,
    }
}

fn push_unique(globs: &mut Vec<String>, glob: String) {
    if !globs.contains(&glob) {
        globs.push(glob);
    }
}

/// Build `include`, workspace `exclude` globs, and Cargo presence for `setup`
/// (`setup` / `setup --polyglot`).
pub(crate) fn setup_workspace_selection(root: &Path, polyglot: bool) -> WorkspaceSelection {
    let workspaces = detect(root);
    let has_root_src = root.join("src").is_dir();
    let exclude = workspace_exclude_globs(&workspaces.excludes);
    let has_cargo = !workspaces.cargo.is_empty();
    if workspaces.is_empty() {
        let include = if !polyglot {
            if root.join("packages").exists() {
                vec![
                    "packages/*/src/**/*.ts".to_owned(),
                    "src/**/*.ts".to_owned(),
                ]
            } else {
                vec!["src/**/*.ts".to_owned()]
            }
        } else {
            vec![
                "src/**/*.{ts,tsx,mts,cts,py}".to_owned(),
                "packages/*/src/**/*.{ts,tsx,mts,cts,py}".to_owned(),
                "apps/*/src/**/*.{ts,tsx,mts,cts,py}".to_owned(),
                "test/**/*.{ts,tsx,mts,cts,py}".to_owned(),
                "tests/**/*.{ts,tsx,mts,cts,py}".to_owned(),
                "docs/**/*.{md,mdx}".to_owned(),
                "migrations/**/*.{sql,ts,py}".to_owned(),
            ]
        };
        return WorkspaceSelection {
            include,
            exclude,
            has_cargo,
        };
    }

    let mut globs = Vec::new();

    if has_root_src {
        if polyglot {
            push_unique(&mut globs, "src/**/*.{ts,tsx,mts,cts,py}".to_owned());
            if has_cargo {
                push_unique(&mut globs, "src/**/*.rs".to_owned());
            }
        } else {
            push_unique(&mut globs, "src/**/*.ts".to_owned());
        }
    }

    for pattern in &workspaces.js_ts {
        let base = strip_recursive_suffix(pattern);
        if polyglot {
            push_unique(&mut globs, format!("{base}/**/*.{{ts,tsx,mts,cts,py}}"));
        } else {
            push_unique(&mut globs, format!("{base}/**/*.ts"));
        }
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
}
