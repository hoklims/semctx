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
}

impl DetectedWorkspaces {
    pub(crate) fn is_empty(&self) -> bool {
        self.js_ts.is_empty() && self.cargo.is_empty()
    }
}

pub(crate) fn detect(root: &Path) -> DetectedWorkspaces {
    let mut js_ts = BTreeSet::new();
    for entry in parse_package_json_workspaces(root) {
        js_ts.insert(entry);
    }
    for entry in parse_pnpm_workspace_yaml(root) {
        js_ts.insert(entry);
    }
    let cargo: BTreeSet<String> = parse_cargo_workspace_members(root).into_iter().collect();
    DetectedWorkspaces {
        js_ts: js_ts.into_iter().collect(),
        cargo: cargo.into_iter().collect(),
    }
}

/// Build `include` globs for `init` (`init --polyglot` / `init --preset` / `init --force`).
/// Preserves existing defaults when no workspace manifests are present or when `src/` exists,
/// and derives valid monorepo globs from `package.json`, `pnpm-workspace.yaml`, or `Cargo.toml`
/// when initializing a workspace repository.
pub(crate) fn init_include_globs(root: &Path, polyglot: bool) -> Vec<String> {
    let workspaces = detect(root);
    let has_root_src = root.join("src").is_dir();
    if workspaces.is_empty() {
        return if polyglot {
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

    globs
}

fn push_unique(globs: &mut Vec<String>, glob: String) {
    if !globs.contains(&glob) {
        globs.push(glob);
    }
}

/// Build `include` globs for `setup` (`setup` / `setup --polyglot`).
pub(crate) fn setup_include_globs(root: &Path, polyglot: bool) -> Vec<String> {
    let workspaces = detect(root);
    let has_root_src = root.join("src").is_dir();
    if workspaces.is_empty() {
        return if !polyglot {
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
    }

    let mut globs = Vec::new();
    let mut push = |glob: String| {
        if !globs.contains(&glob) {
            globs.push(glob);
        }
    };

    if has_root_src {
        if polyglot {
            push("src/**/*.{ts,tsx,mts,cts,py}".to_owned());
        } else {
            push("src/**/*.ts".to_owned());
        }
    }

    for pattern in &workspaces.js_ts {
        let base = strip_recursive_suffix(pattern);
        if polyglot {
            push(format!("{base}/**/*.{{ts,tsx,mts,cts,py}}"));
        } else {
            push(format!("{base}/**/*.ts"));
        }
    }

    if polyglot {
        for member in &workspaces.cargo {
            let base = strip_recursive_suffix(member);
            push(format!("{base}/**/*.rs"));
        }
        push("test/**/*.{ts,tsx,mts,cts,py}".to_owned());
        push("tests/**/*.{ts,tsx,mts,cts,py}".to_owned());
        push("docs/**/*.{md,mdx}".to_owned());
        push("migrations/**/*.{sql,ts,py}".to_owned());
    }

    globs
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

fn parse_package_json_workspaces(root: &Path) -> Vec<String> {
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
        .filter_map(normalize_workspace_pattern)
        .collect()
}

fn parse_yaml_scalar(raw: &str) -> Option<String> {
    normalize_workspace_pattern(unquote_yaml_scalar(raw.trim()))
}

fn parse_pnpm_workspace_yaml(root: &Path) -> Vec<String> {
    let Some(raw) = read_regular_manifest(&root.join("pnpm-workspace.yaml")) else {
        return Vec::new();
    };
    let mut in_packages = false;
    let mut results = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
        if indent == 0 {
            let Some(rest) = trimmed.strip_prefix("packages:") else {
                in_packages = false;
                continue;
            };
            let rest = strip_yaml_comment(rest).trim();
            if let Some(inline) = rest.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                results.extend(inline.split(',').filter_map(parse_yaml_scalar));
                in_packages = false;
            } else {
                in_packages = true;
            }
            continue;
        }
        if in_packages
            && let Some(item) = trimmed.strip_prefix('-')
            && let Some(normalized) = parse_yaml_scalar(strip_yaml_comment(item))
        {
            results.push(normalized);
        }
    }
    results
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

fn parse_cargo_workspace_members(root: &Path) -> Vec<String> {
    let Some(raw) = read_regular_manifest(&root.join("Cargo.toml")) else {
        return Vec::new();
    };
    #[cfg(feature = "native-only")]
    {
        let Ok(parsed) = toml::from_str::<toml::Value>(&raw) else {
            return Vec::new();
        };
        parsed
            .get("workspace")
            .and_then(|workspace| workspace.get("members"))
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .filter_map(normalize_workspace_pattern)
            .collect()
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

        let globs = init_include_globs(root, true);
        assert!(globs.contains(&"apps/*/**/*.ts".to_owned()));
        assert!(globs.contains(&"platform/*/**/*.ts".to_owned()));
        assert!(!globs.iter().any(|g| g.starts_with("src/")));
        assert!(!globs.iter().any(|g| g.contains("legacy")));

        fs::write(
            root.join("package.json"),
            r#"{"name":"acme-monorepo","workspaces":{"packages":["services/*","libs/*"]}}"#,
        )
        .unwrap();
        let globs = init_include_globs(root, true);
        assert!(globs.contains(&"services/*/**/*.ts".to_owned()));
        assert!(globs.contains(&"libs/*/**/*.ts".to_owned()));
        assert!(!globs.iter().any(|g| g.starts_with("src/")));
    }

    #[test]
    fn detects_pnpm_workspace_yaml_and_cargo_workspace_members() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("pnpm-workspace.yaml"),
            "packages:\n  - 'packages/*'\n  - \"modules/*\" # active modules\n  - '!modules/ignored'\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\", \"tools/cli\"]\n",
        )
        .unwrap();

        let detected = detect(root);
        assert_eq!(detected.js_ts, vec!["modules/*", "packages/*"]);
        #[cfg(feature = "native-only")]
        assert_eq!(detected.cargo, vec!["crates/*", "tools/cli"]);

        let globs = init_include_globs(root, true);
        assert!(globs.contains(&"packages/*/**/*.ts".to_owned()));
        assert!(globs.contains(&"modules/*/**/*.ts".to_owned()));
        #[cfg(feature = "native-only")]
        {
            assert!(globs.contains(&"crates/*/**/*.rs".to_owned()));
            assert!(globs.contains(&"tools/cli/**/*.rs".to_owned()));
        }
    }

    #[test]
    fn falls_back_to_src_defaults_when_no_workspaces_exist() {
        let dir = tempfile::tempdir().unwrap();
        let globs = init_include_globs(dir.path(), true);
        assert!(globs.contains(&"src/**/*.ts".to_owned()));
        assert!(globs.contains(&"crates/**/*.rs".to_owned()));
    }
}
