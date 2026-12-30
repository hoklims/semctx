//! Physical inventory shared by mixed ordinary and navigation-only capture.
//! Caller intent determines the limits and the compiler request identity.
use super::*;
use std::collections::BTreeSet;

mod inheritance;

const BYTES: usize = 32 * 1024 * 1024;
pub(crate) fn retain_mixed(
    root: &Path,
    config: &Value,
    discovery: &Value,
    sensitive: bool,
    partial: bool,
) -> Result<CapturedSources, String> {
    if config["version"] != 2
        || config["selectionMode"] != "globs-v1"
        || config.get("analysisProfile").is_some()
    {
        return Err("mixed indexing requires ordinary version 2 globs".into());
    }
    let candidates = discovery["candidates"]
        .as_array()
        .ok_or("missing native candidates")?;
    if candidates.len() > if partial { 20_000 } else { MAX_ENTRIES } {
        return Err("mixed inventory exceeds discovery bound".into());
    }
    if !partial {
        retained::check_layout(root, candidates, true)?;
    }
    let mut subjects = BTreeMap::new();
    let mut inputs = BTreeSet::new();
    let mut known = BTreeMap::new();
    let mut disabled = BTreeSet::new();
    for row in candidates {
        let path = crate::text(row, "relPath")?;
        retained::check_relative(path)?;
        let excluded = row["reason"] == "EXCLUDE_MATCH";
        let off = crate::protocol::disabled_language(config, path);
        if known.insert(path, excluded || off.is_some()).is_some() {
            return Err("duplicate native candidate".into());
        }
        if let Some(language) = off {
            disabled.insert(path);
            if row["selectionDecision"] == "selected" {
                crate::protocol::validate_disabled(row, language)?;
                // Bind the path and reason, never its bytes.
                continue;
            }
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        let configuration = (compiler_configuration(name) && name != "node_modules")
            || name == "pnpm-workspace.yaml"
            || name == "pyproject.toml" && config["languages"]["python"] == "on"
            || retained::is_rust_metadata_path(path) && config["languages"]["rust"] == "on";
        if row["selectionDecision"] == "selected" {
            if row["reason"] != "SELECTED" || row.get("analysisOutcome").is_some() {
                return Err(format!("unsupported mixed selection: {path}"));
            }
            let language = crate::text(row, "language")?;
            if config["languages"][language] == "off" {
                return Err(format!("disabled language mismatch: {path}"));
            }
            subjects.insert(path, language);
        } else if row["selectionDecision"] != "excluded"
            || row["analysisOutcome"] != "not_applicable"
            || !(excluded || row["reason"] == "INCLUDE_MISS")
        {
            return Err(format!("unsupported exclusion: {path}"));
        } else if let Some(language) = off {
            // Exclusion takes precedence in the ledger. Keep the path
            // forbidden to dependency resolution and never read its bytes.
            if row["language"] != language {
                return Err(format!("invalid disabled exclusion: {path}"));
            }
            continue;
        } else if !partial
            && (matches!(row["language"].as_str(), Some("typescript" | "javascript"))
                || configuration && excluded)
        {
            return Err(format!("outside captured compiler scope: {path}"));
        }
        // INCLUDE_MISS may still describe a configuration input. EXCLUDE_MATCH
        // also excludes the path from workspace and dependency resolution.
        if configuration && !excluded {
            inputs.insert(path);
        }
    }
    if !sensitive && !disabled.is_empty() {
        let folded = disabled
            .iter()
            .map(|p| p.to_lowercase())
            .collect::<BTreeSet<_>>();
        if known
            .keys()
            .filter(|p| folded.contains(&p.to_lowercase()))
            .count()
            != folded.len()
        {
            return Err("ambiguous disabled path spelling".into());
        }
    }
    for p in discovery["dependencies"]
        .as_array()
        .ok_or("missing resolution inputs")?
    {
        let path = p.as_str().ok_or("invalid dependency path")?;
        match known.get(path) {
            Some(false) => {
                inputs.insert(path);
            }
            Some(true) if partial && !disabled.contains(path) => continue,
            Some(true) => return Err(format!("excluded or disabled dependency: {path}")),
            None => return Err(format!("dependency outside captured inventory: {path}")),
        }
    }
    let mut tree = CapturedTree::default();
    let rust_enabled = cfg!(feature = "partial-rust") && config["languages"]["rust"] == "on";
    let limit = if !partial {
        MAX_CAPTURE_BYTES
    } else if rust_enabled && subjects.values().any(|&lang| lang == "rust") {
        40 * 1024 * 1024
    } else {
        BYTES
    };
    if subjects.is_empty() {
        return Err("empty mixed discovery".into());
    }
    for file in discovery["files"]
        .as_array()
        .ok_or("missing partial files")?
    {
        let path = crate::text(file, "relPath")?;
        let lang = subjects.remove(path).ok_or("unexpected selected source")?;
        let role = crate::text(file, "role")?;
        let full = root.join(path);
        let source = limited_file(
            root,
            &full,
            if partial {
                BYTES as u64
            } else {
                MAX_FILE_BYTES
            },
        )?;
        if file["language"] != lang || file["content"] != source {
            return Err(format!("mixed source changed: {path}"));
        }
        tree.bytes += source.len();
        if tree.bytes > limit {
            return Err("mixed source capture exceeds configured size limit".into());
        }
        let absolute = path_text(&full)?.replace('\\', "/");
        match (lang, role) {
            ("typescript" | "javascript", "source" | "test") => {
                if role == "test" {
                    tree.roles.insert(path.to_owned(), "test");
                }
                tree.files.insert(absolute, source);
            }
            ("markdown", "document") | ("sql", "migration") | ("python", "source" | "test") => {}
            ("rust", "source" | "test") if rust_enabled && path.ends_with(".rs") => {}
            _ => {
                return Err(format!(
                    "mixed language or role unavailable: {path} ({lang}/{role})"
                ));
            }
        }
    }
    if !subjects.is_empty() {
        return Err("incomplete mixed discovery".into());
    }
    inheritance::capture(root, inputs, &known, sensitive, &mut tree, limit)?;
    let mut result = finish_capture(root.into(), config.clone(), sensitive, tree, true)?;
    result.id = if partial {
        "native-partial-preview"
    } else {
        "native-mixed-preview"
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn disabled_rust_needs_an_active_source_and_cannot_supply_compiler_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let root = normal_root(temp.path().canonicalize().unwrap()).unwrap();
        let config = json!({"repositoryRoot":root,"version":2,"selectionMode":"globs-v1",
            "languages":{"typescript":"on","rust":"off"}});
        fs::write(root.join("old.rs"), [0xff]).unwrap();
        fs::write(root.join("main.ts"), "export const x = 1;").unwrap();
        let mut discovery = json!({"candidates":[
            {"relPath":"old.rs","language":"rust","selectionDecision":"selected","reason":"LANGUAGE_DISABLED","analysisOutcome":"disabled"},
            {"relPath":"main.ts","language":"typescript","selectionDecision":"selected","reason":"SELECTED"}],
            "files":[{"relPath":"main.ts","language":"typescript","role":"source","content":"export const x = 1;"}],
            "dependencies":[]});
        for partial in [true, false] {
            let capture = retain_mixed(&root, &config, &discovery, true, partial).unwrap();
            assert_eq!(capture.files.len(), 1);
            assert!(capture.roots[0].ends_with("/main.ts"));
        }
        discovery["dependencies"] = json!(["old.rs"]);
        assert!(retain_mixed(&root, &config, &discovery, true, false).is_err());
        discovery["dependencies"] = json!([]);
        discovery["candidates"][0]["reason"] = json!("SELECTED");
        assert!(retain_mixed(&root, &config, &discovery, true, false).is_err());
        discovery["candidates"][0]["reason"] = json!("LANGUAGE_DISABLED");
        discovery["candidates"].as_array_mut().unwrap().pop();
        discovery["files"] = json!([]);
        fs::remove_file(root.join("main.ts")).unwrap();
        assert!(
            retain_mixed(&root, &config, &discovery, true, false)
                .is_err_and(|e| e == "empty mixed discovery")
        );
    }

    #[cfg(feature = "partial-rust")]
    #[test]
    fn disabled_inputs_are_inventory_only_across_languages() {
        let temp = tempfile::tempdir().unwrap();
        let root = normal_root(temp.path().canonicalize().unwrap()).unwrap();
        let config = json!({"repositoryRoot":root, "version":2, "selectionMode":"globs-v1",
            "languages":{"typescript":"off","javascript":"off","python":"off","markdown":"off","sql":"off","rust":"on"}});
        let mut discovery = json!({"candidates":[
            {"relPath":"lib.rs","language":"rust","selectionDecision":"selected","reason":"SELECTED"}],
            "files":[{"relPath":"lib.rs","language":"rust","role":"source","content":"pub fn example() {}"}],
            "dependencies":[]});
        fs::write(root.join("lib.rs"), "pub fn example() {}").unwrap();
        let cases = [
            ("a.ts", "typescript"),
            ("b.tsx", "typescript"),
            ("c.mts", "typescript"),
            ("d.cts", "typescript"),
            ("d.d.ts", "typescript"),
            ("a.js", "javascript"),
            ("b.jsx", "javascript"),
            ("c.mjs", "javascript"),
            ("d.cjs", "javascript"),
            ("a.py", "python"),
            ("a.md", "markdown"),
            ("a.mdx", "markdown"),
            ("a.sql", "sql"),
        ];
        for (path, language) in cases {
            fs::write(root.join(path), [0xff]).unwrap();
            discovery["candidates"].as_array_mut().unwrap().push(json!({
                "relPath":path, "language":language, "selectionDecision":"selected",
                "reason":"LANGUAGE_DISABLED", "analysisOutcome":"disabled"
            }));
        }
        for partial in [true, false] {
            let capture = retain_mixed(&root, &config, &discovery, true, partial).unwrap();
            assert!(capture.files.is_empty() && capture.roots.is_empty());
            for reason in ["EXCLUDE_MATCH", "INCLUDE_MISS"] {
                let mut omitted = discovery.clone();
                for row in omitted["candidates"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .skip(1)
                {
                    row["selectionDecision"] = json!("excluded");
                    row["reason"] = json!(reason);
                    row["analysisOutcome"] = json!("not_applicable");
                }
                let opaque = retain_mixed(&root, &config, &omitted, true, partial).unwrap();
                assert!(opaque.files.is_empty() && opaque.roots.is_empty());
                for path in ["a.ts", "a.js"] {
                    omitted["dependencies"] = json!([path]);
                    assert!(
                        retain_mixed(&root, &config, &omitted, true, partial)
                            .is_err_and(|e| e.starts_with("excluded or disabled dependency:"))
                    );
                }
            }
            for (path, _) in cases {
                let mut invalid = discovery.clone();
                invalid["dependencies"] = json!([path]);
                assert!(
                    retain_mixed(&root, &config, &invalid, true, partial)
                        .is_err_and(|e| e.starts_with("excluded or disabled dependency:"))
                );
            }
        }
    }

    #[test]
    fn ambiguous_disabled_inputs_and_injected_contents_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let root = normal_root(temp.path().canonicalize().unwrap()).unwrap();
        let config = json!({"repositoryRoot":root,"version":2,"selectionMode":"globs-v1",
            "languages":{"typescript":"on","python":"off","javascript":"off"}});
        fs::write(root.join("main.ts"), "export const x = 1;").unwrap();
        fs::write(root.join("old.py"), [0xff]).unwrap();
        let discovery = json!({"candidates":[
            {"relPath":"old.py","language":"python","selectionDecision":"selected","reason":"LANGUAGE_DISABLED","analysisOutcome":"disabled"},
            {"relPath":"main.ts","language":"typescript","selectionDecision":"selected","reason":"SELECTED"}],
            "files":[{"relPath":"main.ts","language":"typescript","role":"source","content":"export const x = 1;"}],
            "dependencies":[]});
        for partial in [true, false] {
            let capture = retain_mixed(&root, &config, &discovery, true, partial).unwrap();
            assert_eq!(capture.files.len(), 1);
            for (key, value) in [
                ("language", "javascript"),
                ("reason", "SELECTED"),
                ("analysisOutcome", "unsupported"),
                ("content", "secret"),
                ("relPath", "old.txt"),
                ("selectionDecision", "excluded"),
            ] {
                let mut invalid = discovery.clone();
                invalid["candidates"][0][key] = json!(value);
                assert!(retain_mixed(&root, &config, &invalid, true, partial).is_err());
            }
            let mut invalid = discovery.clone();
            invalid["files"].as_array_mut().unwrap().push(
                json!({"relPath":"old.py","language":"python","role":"source","content":"secret"}),
            );
            assert!(
                retain_mixed(&root, &config, &invalid, true, partial)
                    .is_err_and(|e| e == "unexpected selected source")
            );
            let mut alias = discovery.clone();
            alias["candidates"].as_array_mut().unwrap().push(
                json!({"relPath":"OLD.py","language":"python","selectionDecision":"selected","reason":"LANGUAGE_DISABLED","analysisOutcome":"disabled"}));
            assert!(
                retain_mixed(&root, &config, &alias, false, partial)
                    .is_err_and(|e| e == "ambiguous disabled path spelling")
            );
        }
    }

    #[test]
    fn excluded_inputs_stay_unread_even_when_probed_as_dependencies() {
        let temp = tempfile::tempdir().unwrap();
        let root = normal_root(temp.path().canonicalize().unwrap()).unwrap();
        let config = json!({"repositoryRoot":root, "version":2, "selectionMode":"globs-v1",
            "languages":{"typescript":"on","python":"on","rust":"on"}});
        fs::write(root.join("main.ts"), "export const x = 1;").unwrap();
        fs::write(root.join("package.json"), "{}").unwrap();
        fs::create_dir(root.join("hidden")).unwrap();
        let hidden = [
            "hidden/package.json",
            "hidden/pnpm-workspace.yaml",
            "hidden/tsconfig.json",
            "hidden/Cargo.toml",
            "hidden/pyproject.toml",
            "hidden/resolver.json",
        ];
        let mut candidates = vec![
            json!({"relPath":"main.ts","language":"typescript","selectionDecision":"selected","reason":"SELECTED"}),
            json!({"relPath":"package.json","language":"unknown","selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":"INCLUDE_MISS"}),
        ];
        for path in hidden {
            fs::write(root.join(path), [0xff]).unwrap();
            candidates.push(json!({"relPath":path,"language":"unknown","selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":"EXCLUDE_MATCH"}));
        }
        let mut discovery = json!({"candidates":candidates,"files":[{"relPath":"main.ts","language":"typescript","role":"source","content":"export const x = 1;"}],
            "dependencies":["hidden/tsconfig.json","hidden/resolver.json"]});
        let captured = retain_mixed(&root, &config, &discovery, true, true).unwrap();
        assert_eq!(captured.files.len(), 2);
        assert!(
            captured
                .files
                .keys()
                .any(|name| name.ends_with("/package.json"))
        );
        assert!(
            retain_mixed(&root, &config, &discovery, true, false)
                .is_err_and(|e| e.starts_with("outside captured compiler scope:"))
        );
        discovery["dependencies"] = json!(["unlisted.json"]);
        assert!(
            retain_mixed(&root, &config, &discovery, true, true)
                .is_err_and(|e| e.starts_with("dependency outside captured inventory:"))
        );
    }

    #[test]
    fn captures_pnpm_workspace_yaml_in_mixed_mode_and_refuses_excluded_in_ordinary() {
        let temp = tempfile::tempdir().unwrap();
        let root = normal_root(temp.path().canonicalize().unwrap()).unwrap();
        let config = json!({"repositoryRoot":root, "version":2, "selectionMode":"globs-v1",
            "languages":{"typescript":"on","javascript":"on"}});
        fs::write(root.join("main.ts"), "export const x = 1;").unwrap();
        fs::write(
            root.join("pnpm-workspace.yaml"),
            "packages:\n  - 'packages/*'\n",
        )
        .unwrap();
        let discovery = json!({
            "candidates": [
                {"relPath":"main.ts","language":"typescript","selectionDecision":"selected","reason":"SELECTED"},
                {"relPath":"pnpm-workspace.yaml","language":"unknown","selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":"INCLUDE_MISS"}
            ],
            "files": [{"relPath":"main.ts","language":"typescript","role":"source","content":"export const x = 1;"}],
            "dependencies": []
        });
        for partial in [false, true] {
            let captured = retain_mixed(&root, &config, &discovery, true, partial).unwrap();
            assert!(
                captured
                    .files
                    .keys()
                    .any(|name| name.ends_with("/pnpm-workspace.yaml"))
            );
        }
        let mut excluded = discovery;
        excluded["candidates"][1]["reason"] = json!("EXCLUDE_MATCH");
        assert!(
            retain_mixed(&root, &config, &excluded, true, false)
                .is_err_and(|e| e.starts_with("outside captured compiler scope:"))
        );
        let partial_excluded = retain_mixed(&root, &config, &excluded, true, true).unwrap();
        assert!(
            !partial_excluded
                .files
                .keys()
                .any(|name| name.ends_with("/pnpm-workspace.yaml"))
        );
    }

    #[test]
    fn captures_rust_metadata_files_when_rust_is_enabled() {
        let temp = tempfile::tempdir().unwrap();
        let root = normal_root(temp.path().canonicalize().unwrap()).unwrap();
        fs::create_dir_all(root.join(".cargo")).unwrap();
        fs::write(root.join("main.ts"), "export const x = 1;").unwrap();
        let metadata = [
            ("Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("Cargo.lock", "version = 3\n"),
            ("rust-toolchain", "1.95.0\n"),
            ("rust-toolchain.toml", "[toolchain]\nchannel = \"1.95.0\"\n"),
            (".cargo/config", "[net]\noffline = true\n"),
            (".cargo/config.toml", "[build]\njobs = 1\n"),
        ];
        let mut candidates = vec![
            json!({"relPath":"main.ts","language":"typescript","selectionDecision":"selected","reason":"SELECTED"}),
        ];
        for (path, content) in metadata {
            fs::write(root.join(path), content).unwrap();
            candidates.push(json!({"relPath":path,"language":"unknown","selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":"INCLUDE_MISS"}));
        }
        let discovery = json!({
            "candidates": candidates,
            "files": [{"relPath":"main.ts","language":"typescript","role":"source","content":"export const x = 1;"}],
            "dependencies": []
        });
        let enabled = json!({"repositoryRoot":root,"version":2,"selectionMode":"globs-v1",
            "languages":{"typescript":"on","rust":"on"}});
        for partial in [false, true] {
            let captured = retain_mixed(&root, &enabled, &discovery, true, partial).unwrap();
            for (path, _) in metadata {
                assert!(
                    captured.files.keys().any(|name| name.ends_with(&format!("/{path}"))),
                    "missing {path} (partial={partial})"
                );
            }
        }
        let disabled = json!({"repositoryRoot":root,"version":2,"selectionMode":"globs-v1",
            "languages":{"typescript":"on","rust":"off"}});
        for partial in [false, true] {
            let captured = retain_mixed(&root, &disabled, &discovery, true, partial).unwrap();
            for (path, _) in metadata {
                assert!(
                    !captured.files.keys().any(|name| name.ends_with(&format!("/{path}"))),
                    "unexpectedly captured {path} (partial={partial})"
                );
            }
        }
        let mut excluded = discovery;
        excluded["candidates"][2]["reason"] = json!("EXCLUDE_MATCH");
        assert!(
            retain_mixed(&root, &enabled, &excluded, true, false)
                .is_err_and(|e| e.starts_with("outside captured compiler scope:"))
        );
    }
}
