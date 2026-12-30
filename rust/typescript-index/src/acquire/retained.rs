use super::*;

// Private protocol captures can also be materialized historical revisions.
// The CLI supplies the configuration for those roots, which contain no .git
// or .semctx directory. The ordinary preview's Git requirement is unchanged.
pub(crate) fn retain_discovery(
    root: &Path,
    config: &Value,
    discovery: &Value,
    sensitive: bool,
) -> Result<CapturedSources, String> {
    let mut tree = CapturedTree::default();
    let mut subjects = BTreeMap::new();
    let candidates = discovery["candidates"]
        .as_array()
        .ok_or("missing discovery candidates")?;
    check_layout(root, candidates, false)?;
    if candidates.len() > MAX_ENTRIES {
        return Err("repository exceeds capture entry limit".into());
    }
    for candidate in candidates {
        let path = crate::text(candidate, "relPath")?;
        check_relative(path)?;
        let language = crate::text(candidate, "language")?;
        if candidate["selectionDecision"] == "excluded" {
            if candidate["analysisOutcome"] != "not_applicable"
                || candidate["reason"].as_str().is_none()
            {
                return Err(format!("invalid exclusion: {path}"));
            }
            if matches!(language, "typescript" | "javascript") {
                return Err(format!("outside captured compiler scope: {path}"));
            }
            if compiler_configuration(path.rsplit('/').next().unwrap_or(path)) {
                if candidate["reason"] == "EXCLUDE_MATCH" {
                    return Err(format!(
                        "explicitly excluded compiler configuration: {path}"
                    ));
                }
                retain_config(root, path, &mut tree)?;
            }
        } else if candidate["selectionDecision"] != "selected"
            || candidate["reason"] != "SELECTED"
            || candidate.get("analysisOutcome").is_some()
            || !(matches!(language, "typescript" | "javascript")
                || (language == "markdown" && (path.ends_with(".md") || path.ends_with(".mdx")))
                || (language == "sql" && path.ends_with(".sql")))
            || [".d.ts", ".d.mts", ".d.cts"]
                .iter()
                .any(|suffix| path.ends_with(suffix))
        {
            return Err(format!(
                "unsupported native subject: {path} ({})",
                candidate["reason"]
            ));
        } else if subjects.insert(path, language).is_some() {
            return Err(format!("duplicate native subject: {path}"));
        }
    }
    for file in discovery["files"]
        .as_array()
        .ok_or("missing discovered files")?
    {
        let path = crate::text(file, "relPath")?;
        let lang = subjects
            .remove(path)
            .ok_or("discovery file has no unique selected subject")?;
        if file
            .get("language")
            .is_some_and(|language| language != lang)
        {
            return Err(format!("discovery language mismatch: {path}"));
        }
        let source = regular_file(root, &root.join(path))?;
        if file["content"] != source {
            return Err(format!("source changed during native discovery: {path}"));
        }
        tree.bytes += source.len();
        if tree.bytes > MAX_CAPTURE_BYTES {
            return Err("repository exceeds capture byte limit".into());
        }
        // Documents and migrations are independently projected by their readers.
        // Their bytes stay in discovery and the input manifest. They must
        // never be passed to the TypeScript compiler as roots.
        if matches!(lang, "markdown" | "sql") {
            let role = if lang == "markdown" {
                "document"
            } else {
                "migration"
            };
            if file["role"] != role {
                return Err(format!("invalid native {role} role: {path}"));
            }
            continue;
        }
        match file["role"].as_str() {
            Some("test") => {
                tree.roles.insert(path.to_owned(), "test");
            }
            Some("source") => {}
            _ => return Err(format!("unsupported native source role: {path}")),
        }
        tree.files
            .insert(path_text(&root.join(path))?.replace('\\', "/"), source);
    }
    if !subjects.is_empty() || tree.files.is_empty() {
        return Err("native capture needs complete nonempty source coverage".into());
    }
    finish_capture(root.to_owned(), config.clone(), sensitive, tree, true)
}

pub(super) fn check_relative(path: &str) -> Result<(), String> {
    if path.contains(['\\', ':', '\0', '\r', '\n'])
        || path.split('/').count() > MAX_DEPTH + 1
        || path
            .split('/')
            .any(|p| matches!(p, "" | "." | "..") || EXCLUDED.contains(&p))
    {
        return Err("invalid discovery path".into());
    }
    Ok(())
}

pub(super) fn is_rust_metadata_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(
        name,
        "Cargo.toml" | "Cargo.lock" | "rust-toolchain" | "rust-toolchain.toml"
    ) || matches!(path, ".cargo/config" | ".cargo/config.toml")
        || path.ends_with("/.cargo/config")
        || path.ends_with("/.cargo/config.toml")
}

// Legacy exclusions can remove entire paths from the producer's ledger. Check
// the physical layout independently so an excluded resolver input is never
// mistaken for an absent file, including for temporary merge-base directories.
pub(super) fn check_layout(root: &Path, candidates: &[Value], mixed: bool) -> Result<(), String> {
    let paths = candidates
        .iter()
        .filter_map(|row| row["relPath"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if paths.len() != candidates.len() {
        return Err("duplicate or invalid discovery path".into());
    }
    let mut pending = vec![root.to_owned()];
    let mut seen = 0;
    while let Some(dir) = pending.pop() {
        let entries = dir.read_dir().map_err(|e| e.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            seen += 1;
            if seen > MAX_ENTRIES {
                return Err("native layout exceeds entry limit".into());
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "invalid workspace filename")?;
            if name == ".git" && dir != root {
                return Err("nested Git repository".into());
            }
            let path = entry.path();
            let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
            let rel_text = path_text(rel)?.replace('\\', "/");
            if (compiler_configuration(&name)
                || mixed
                    && (matches!(name.as_str(), "pyproject.toml" | "pnpm-workspace.yaml")
                        || is_rust_metadata_path(&rel_text)))
                && ((!mixed && dir != root) || !paths.contains(rel_text.as_str()))
            {
                let detail = if !mixed && dir != root {
                    "nested project configuration is not supported in flat/v1 mode; migrate .semctx/config.json to version 2 with selectionMode \"globs-v1\" or exclude it"
                } else {
                    "configuration file on disk is missing from discovery candidates; check include/exclude rules in .semctx/config.json and re-run semctx index"
                };
                return Err(format!("uncaptured compiler input: {rel_text} ({detail})"));
            }
            if EXCLUDED.contains(&name.as_str()) {
                continue;
            }
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_file()
                && matches!(
                    path.extension().and_then(|v| v.to_str()),
                    Some("ts" | "mts" | "cts" | "tsx" | "js" | "jsx" | "mjs" | "cjs")
                )
                && !paths.contains(rel_text.as_str())
            {
                return Err(format!(
                    "uncaptured compiler source: {rel_text} (source file on disk is missing from discovery candidates; check include/exclude rules in .semctx/config.json and re-run semctx index)"
                ));
            }
            if kind.is_symlink() || rel.components().count() > MAX_DEPTH + 1 {
                return Err("unsupported link or directory depth".into());
            }
            if !mixed
                && (matches!(name.as_str(), "pnpm-workspace.yaml" | "pyproject.toml")
                    || kind.is_dir() && (dir == root.join("packages") || dir == root.join("apps")))
            {
                return Err(format!(
                    "unsupported workspace item: {rel_text} (multi-package workspace layout is not supported in flat/v1 mode; migrate .semctx/config.json to version 2 with selectionMode \"globs-v1\" and enable the needed languages)"
                ));
            }
            if kind.is_dir() {
                pending.push(path);
            }
        }
    }
    Ok(())
}

/// Confirm that the physical file inventory outside `EXCLUDED` still matches
/// `candidates` exactly (independent of `.gitignore`). Used to revalidate a
/// prior pinned capture without spawning the compiler again.
pub(crate) fn verify_physical_inventory(
    root: &Path,
    config: &Value,
    candidates: &[Value],
) -> Result<(), String> {
    let expected = candidates
        .iter()
        .filter_map(|row| row["relPath"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if expected.len() != candidates.len() {
        return Err("duplicate or invalid discovery path".into());
    }
    let v1_excludes: Vec<String> = if config["version"] == 1 {
        config["exclude"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|p| p.replace('*', ""))
            .collect()
    } else {
        Vec::new()
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut pending = vec![root.to_owned()];
    let mut entries_checked = 0usize;
    while let Some(dir) = pending.pop() {
        for entry in dir.read_dir().map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            entries_checked += 1;
            if entries_checked > MAX_ENTRIES {
                return Err("native layout exceeds entry limit".into());
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "invalid workspace filename")?;
            if EXCLUDED.contains(&name.as_str()) {
                continue;
            }
            let path = entry.path();
            let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() || rel.components().count() > MAX_DEPTH + 1 {
                return Err("unsupported link or directory depth".into());
            }
            if meta.is_dir() {
                if std::fs::symlink_metadata(path.join(".git")).is_ok() {
                    return Err("nested Git repository".into());
                }
                pending.push(path);
            } else if meta.is_file() {
                let rel_text = path_text(rel)?.replace('\\', "/");
                if !v1_excludes.is_empty() && v1_excludes.iter().any(|p| rel_text.contains(p)) {
                    continue;
                }
                if !expected.contains(rel_text.as_str()) {
                    return Err(format!("repository inventory changed: {rel_text}"));
                }
                seen.insert(rel_text);
            }
        }
    }
    if seen.len() != expected.len() {
        return Err("repository inventory changed: candidate missing".into());
    }
    Ok(())
}

fn supported_tsconfig(value: &Value) -> bool {
    let Some(top) = value.as_object() else {
        return false;
    };
    if top
        .keys()
        .any(|k| !matches!(k.as_str(), "compilerOptions" | "include"))
        || top
            .get("include")
            .is_some_and(|v| v.as_array().is_none_or(|a| !a.iter().all(Value::is_string)))
    {
        return false;
    }
    let Some(options) = top.get("compilerOptions") else {
        return true;
    };
    let Some(options) = options.as_object() else {
        return false;
    };
    options.iter().all(|(key, value)| match key.as_str() {
        "target" => value
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("es2022")),
        "module" => value
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("esnext")),
        "moduleResolution" => value
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("bundler")),
        "baseUrl" => value == ".",
        "noEmit" | "skipLibCheck" | "allowJs" => value == true,
        "strict" | "checkJs" => value.is_boolean(),
        "types" => value == &json!([]),
        "paths" => value.as_object().is_some_and(|paths| {
            paths
                .iter()
                .all(|(key, targets)| safe_mapping(key, targets))
        }),
        _ => false,
    })
}

fn safe_mapping(key: &str, targets: &Value) -> bool {
    let Some(values) = targets.as_array() else {
        return false;
    };
    let wildcards = key.matches('*').count();
    !key.is_empty()
        && wildcards <= 1
        && !values.is_empty()
        && values.iter().all(|value| {
            let Some(target) = value.as_str() else {
                return false;
            };
            let rel = target.strip_prefix("./").unwrap_or(target);
            check_relative(rel).is_ok() && rel.matches('*').count() <= wildcards
        })
}

fn retain_config(root: &Path, path: &str, tree: &mut CapturedTree) -> Result<(), String> {
    if path == "package.json" {
        capture_compiler_input(root, path, tree, true)?;
        let key = path_text(&root.join(path))?.to_owned();
        let text = tree
            .compiler_inputs
            .remove(&key)
            .ok_or("package capture missing")?;
        tree.compiler_inputs.insert(key.replace('\\', "/"), text);
        return Ok(());
    }
    if path != "tsconfig.json" {
        return Err(format!("unsupported compiler configuration: {path}"));
    }
    let file = root.join(path);
    let source = regular_file(root, &file)?;
    let value: Value = serde_json::from_str(&source).map_err(|e| e.to_string())?;
    if !supported_tsconfig(&value) {
        return Err("unsupported compiler options or inherited tsconfig".into());
    }
    tree.compiler_inputs
        .insert(path_text(&file)?.replace('\\', "/"), source);
    Ok(())
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use std::fs;

    fn discover_for(
        config: Value,
        extra: Option<Value>,
        metadata: &[(&str, &str)],
    ) -> Result<CapturedSources, String> {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("main.ts"), "export const x=1;").unwrap();
        for (name, content) in metadata {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let mut candidates = vec![
            json!({"relPath":"main.ts","language":"typescript","selectionDecision":"selected","reason":"SELECTED"}),
        ];
        candidates.extend(extra);
        let discovery = json!({"candidates":candidates,"files":[{"relPath":"main.ts","language":"typescript","role":"source","content":"export const x=1;"}]});
        let root = normal_root(root.canonicalize().unwrap()).unwrap();
        retain_discovery(&root, &config, &discovery, true)
    }

    fn excluded(path: &str, reason: &str) -> Value {
        json!({"relPath":path,"language":"unknown","selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":reason})
    }

    #[test]
    fn refuses_unsupported_settings_and_configuration_missing_from_discovery() {
        let path = "tsconfig.json";
        let cfg = json!({"version":2,"repositoryRoot":"."});
        for contents in [
            r#"{"compilerOptions":{"notARealOption":true}}"#,
            r#"{"compilerOptions":{"paths":{"@local/*":["../other/*"]}}}"#,
            r#"{"extends":"./parent.json","compilerOptions":{}}"#,
            r#"{"compilerOptions":{"paths":{"@local/*":42}}}"#,
        ] {
            assert!(
                discover_for(
                    cfg.clone(),
                    Some(excluded(path, "INCLUDE_MISS")),
                    &[(path, contents)]
                )
                .is_err(),
                "{contents}"
            );
        }
        assert!(
            discover_for(
                json!({"version":1,"repositoryRoot":"."}),
                None,
                &[(path, "{}")]
            )
            .is_err()
        );
        assert!(
            discover_for(
                cfg,
                Some(excluded(path, "INCLUDE_MISS")),
                &[(
                    path,
                    r#"{"compilerOptions":{"paths":{"@app/*":["src/*"]}}}"#
                )]
            )
            .is_ok()
        );
    }

    #[test]
    fn a_declared_test_dependency_never_admits_an_uncaptured_package() {
        let root = tempfile::tempdir().unwrap();
        let dependencies = json!({"vitest":"4.1.10"});
        assert!(uninstalled_dev_dependencies(root.path(), &dependencies));
        for bad in [
            json!({"local":"file:./local"}),
            json!({"local":"workspace:*"}),
            json!({"test":"1.0.*"}),
            json!({"../test":"1.0.0"}),
            json!({"test":true}),
            json!([]),
        ] {
            assert!(!uninstalled_dev_dependencies(root.path(), &bad));
        }
        fs::create_dir(root.path().join("node_modules")).unwrap();
        assert!(!uninstalled_dev_dependencies(root.path(), &dependencies));
    }

    #[test]
    fn refuses_unmodeled_workspaces_and_excluded_manifests() {
        let uncaptured_source = discover_for(
            json!({"version":1,"repositoryRoot":"."}),
            None,
            &[("src/distance.ts", "export const x=1;")],
        )
        .err()
        .unwrap();
        assert!(
            uncaptured_source.contains("src/distance.ts")
                && uncaptured_source.contains("semctx index"),
            "{uncaptured_source}"
        );
        let cfg = json!({"version":2,"repositoryRoot":"."});
        for (path, expected_rel) in [
            ("pyproject.toml", "pyproject.toml"),
            ("nested/pyproject.toml", "nested/pyproject.toml"),
            ("pnpm-workspace.yaml", "pnpm-workspace.yaml"),
            ("apps/sample/x.txt", "apps/sample"),
            ("packages/core/x.txt", "packages/core"),
            ("nested/package.json", "nested/package.json"),
        ] {
            let err = discover_for(cfg.clone(), None, &[(path, "{}")])
                .err()
                .unwrap();
            assert!(
                err.contains(expected_rel) && err.contains("globs-v1"),
                "{path}: {err}"
            );
        }
        let manifest = [(
            "package.json",
            r#"{"private":true,"type":"module","name":"example"}"#,
        )];
        assert!(
            discover_for(
                cfg.clone(),
                Some(excluded("package.json", "EXCLUDE_MATCH")),
                &manifest
            )
            .is_err()
        );
        assert!(
            discover_for(
                cfg,
                Some(excluded("package.json", "INCLUDE_MISS")),
                &manifest
            )
            .is_ok()
        );
    }

    #[test]
    fn check_layout_allows_captured_pnpm_workspace_only_in_mixed_mode() {
        let temp = tempfile::tempdir().unwrap();
        let root = normal_root(temp.path().canonicalize().unwrap()).unwrap();
        fs::write(
            root.join("pnpm-workspace.yaml"),
            "packages:\n  - 'packages/*'\n",
        )
        .unwrap();
        let candidates = [excluded("pnpm-workspace.yaml", "INCLUDE_MISS")];
        assert!(check_layout(&root, &candidates, true).is_ok());
        let missing = check_layout(&root, &[], true).err().unwrap();
        assert!(
            missing.contains("pnpm-workspace.yaml") && missing.contains("semctx index"),
            "{missing}"
        );
        let flat = check_layout(&root, &candidates, false).err().unwrap();
        assert!(
            flat.contains("pnpm-workspace.yaml") && flat.contains("globs-v1"),
            "{flat}"
        );
    }

    #[test]
    fn check_layout_requires_rust_metadata_files_in_mixed_mode() {
        let temp = tempfile::tempdir().unwrap();
        let root = normal_root(temp.path().canonicalize().unwrap()).unwrap();
        fs::create_dir_all(root.join(".cargo")).unwrap();
        let metadata = [
            "Cargo.lock",
            "rust-toolchain",
            "rust-toolchain.toml",
            ".cargo/config",
            ".cargo/config.toml",
        ];
        for path in metadata {
            fs::write(root.join(path), "x\n").unwrap();
        }
        let all: Vec<Value> = metadata
            .iter()
            .map(|path| excluded(path, "INCLUDE_MISS"))
            .collect();
        assert!(check_layout(&root, &all, true).is_ok());
        assert!(check_layout(&root, &[], false).is_ok());
        for omitted in metadata {
            let partial: Vec<Value> = metadata
                .iter()
                .filter(|path| **path != omitted)
                .map(|path| excluded(path, "INCLUDE_MISS"))
                .collect();
            let err = check_layout(&root, &partial, true).err().unwrap();
            assert!(err.contains(omitted), "{omitted}: {err}");
        }
    }
}
