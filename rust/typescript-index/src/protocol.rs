//! Private comparison path for the native compiler. Never selected by distribution builds.
//! This is an ordinary observation, not an admission for qualified-static-v1.
use crate::{
    CapturedSources,
    acquire::{normal_root, retain_discovery, verify_physical_inventory},
    analyze::run_compiler,
    preview::{PreviewAssets, compiler_digest, preview_assets, workspace_projection},
    project_batch,
    sidecar::{build_bound_sidecar, manifest_digest},
    text,
};
use semctx_canonical::digest_canonical;
use semctx_config_projection::{ConfigProjection, project_config};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

mod binding;
mod compose;
pub(crate) mod workspace;

type Result<T> = std::result::Result<T, String>;

fn bytes_id(text: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text.as_bytes()))
}

// Keep this extension map aligned with the pinned physical discovery producer.
// Never trust a row's declared language to decide whether its bytes can be read.
pub(crate) fn disabled_language(config: &Value, path: &str) -> Option<&'static str> {
    let language = match path.rsplit_once('.')?.1 {
        "ts" | "tsx" | "mts" | "cts" => "typescript",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "py" => "python",
        "md" | "mdx" => "markdown",
        "sql" => "sql",
        "rs" => "rust",
        _ => return None,
    };
    (config["languages"][language] == "off").then_some(language)
}

pub(crate) fn validate_disabled(row: &Value, language: &str) -> Result<()> {
    if row["language"] != language
        || row["selectionDecision"] != "selected"
        || row["analysisOutcome"] != "disabled"
        || row["reason"] != "LANGUAGE_DISABLED"
        || row.as_object().map(|object| object.len()) != Some(5)
    {
        return Err("invalid disabled candidate".into());
    }
    Ok(())
}

fn has_mixed_sources(config: &Value, discovery: &Value) -> bool {
    discovery["files"].as_array().is_some_and(|files| {
        files
            .iter()
            .any(|file| matches!(file["language"].as_str(), Some("python" | "rust")))
    }) || discovery["candidates"].as_array().is_some_and(|rows| {
        // Disabled sources have no content in files. Bind their selection
        // in the mixed inventory as well, including for verification replay.
        rows.iter().any(|row| {
            row["selectionDecision"] == "selected" && row["analysisOutcome"] == "disabled"
                || row["selectionDecision"] == "excluded"
                    && matches!(
                        row["relPath"]
                            .as_str()
                            .and_then(|path| disabled_language(config, path)),
                        Some("typescript" | "javascript")
                    )
        })
    })
}

// Nested TS/JS projects (and pnpm workspaces) need the retained workspace
// reader even if all the selected sources use a single language. Do not opt
// flat projects into this path merely because a different, unselected package
// exists or because a disabled language appears outside active settings.
fn has_typescript_workspace(config: &Value, discovery: &Value) -> bool {
    let Some(files) = discovery["files"].as_array() else {
        return false;
    };
    let languages = &config["languages"];
    let ts_on = languages["typescript"] == "on";
    let js_on = languages["javascript"] == "on";
    if !ts_on && !js_on {
        return false;
    }
    let mut root_workspace = false;
    let roots: BTreeSet<_> = discovery["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let rel = row["relPath"].as_str()?;
            if rel == "pnpm-workspace.yaml" {
                root_workspace = true;
                return None;
            }
            let (root, name) = rel.rsplit_once('/')?;
            ((crate::acquire::compiler_configuration(name)
                && !name.eq_ignore_ascii_case("node_modules"))
                || name == "pnpm-workspace.yaml")
                .then_some(root)
        })
        .collect();
    if !root_workspace && roots.is_empty() {
        return false;
    }
    files.iter().any(|file| {
        let enabled = match file["language"].as_str() {
            Some("typescript") => ts_on,
            Some("javascript") => js_on,
            _ => false,
        };
        enabled
            && (root_workspace
                || file["relPath"].as_str().is_some_and(|path| {
                    path.match_indices('/')
                        .any(|(i, _)| roots.contains(&path[..i]))
                }))
    })
}

fn requires_workspace(config: &Value, discovery: &Value) -> bool {
    let languages = &config["languages"];
    let mixed = languages["python"] == "on"
        || languages["rust"] == "on"
        || languages
            .as_object()
            .is_some_and(|settings| settings.values().any(|mode| mode == "off"));
    mixed && has_mixed_sources(config, discovery) || has_typescript_workspace(config, discovery)
}

#[cfg(test)]
#[test]
fn nested_workspace_capture_requires_an_enabled_js_or_ts_descendant() {
    let ts_only = json!({"languages":{"typescript":"on"}});
    for (manifest, path, language, expected) in [
        (
            "packages/app/package.json",
            "packages/app/src/a.ts",
            "typescript",
            true,
        ),
        ("lib/tsconfig.json", "lib/a.ts", "typescript", true),
        ("lib/tsconfig.app.json", "lib/a.ts", "typescript", true),
        ("lib/jsconfig.json", "lib/a.ts", "typescript", true),
        ("lib/jsconfig.base.json", "lib/a.ts", "typescript", true),
        ("pnpm-workspace.yaml", "packages/a/a.ts", "typescript", true),
        (
            "sub/pnpm-workspace.yaml",
            "sub/packages/a/a.ts",
            "typescript",
            true,
        ),
        ("sub/pnpm-workspace.yaml", "other/a.ts", "typescript", false),
        ("lib/package.json", "library/a.ts", "typescript", false),
        ("lib/package.json", "lib/a.js", "javascript", false),
        ("package.json", "lib/a.ts", "typescript", false),
    ] {
        let inventory = json!({"files":[{"language":language,"relPath":path}],
                               "candidates":[{"relPath":manifest}]});
        assert_eq!(
            requires_workspace(&ts_only, &inventory),
            expected,
            "ts_only {manifest} {path}"
        );
    }

    let js_only = json!({"languages":{"javascript":"on"}});
    for (manifest, path, language, expected) in [
        ("lib/package.json", "lib/a.js", "javascript", true),
        ("lib/jsconfig.json", "lib/a.js", "javascript", true),
        ("lib/jsconfig.app.json", "lib/a.js", "javascript", true),
        ("lib/tsconfig.base.json", "lib/a.js", "javascript", true),
        ("pnpm-workspace.yaml", "src/a.js", "javascript", true),
        ("lib/package.json", "other/a.js", "javascript", false),
        ("package.json", "lib/a.js", "javascript", false),
        ("lib/package.json", "lib/a.ts", "typescript", false),
    ] {
        let inventory = json!({"files":[{"language":language,"relPath":path}],
                               "candidates":[{"relPath":manifest}]});
        assert_eq!(
            requires_workspace(&js_only, &inventory),
            expected,
            "js_only {manifest} {path}"
        );
    }

    let js_off = json!({"languages":{"typescript":"on","javascript":"off"}});
    let js_inventory = json!({
        "files": [{"language":"javascript","relPath":"lib/a.js"}],
        "candidates": [{"relPath":"lib/package.json"}]
    });
    assert!(!requires_workspace(&js_off, &js_inventory));
    let ts_inventory = json!({
        "files": [{"language":"typescript","relPath":"lib/a.ts"}],
        "candidates": [{"relPath":"lib/jsconfig.json"}]
    });
    assert!(requires_workspace(&js_off, &ts_inventory));
}

#[cfg(test)]
#[test]
fn revalidate_captured_catches_gitignored_edits_additions_and_deletions_without_compiler() {
    let bundle = tempfile::tempdir().unwrap();
    std::fs::write(bundle.path().join("case-mode"), "case-sensitive").unwrap();

    let repo = tempfile::tempdir().unwrap();
    let root = normal_root(repo.path().canonicalize().unwrap()).unwrap();
    std::fs::write(root.join(".gitignore"), "ignored.ts\nextra.py\n").unwrap();
    std::fs::write(root.join("README.txt"), "notes\n").unwrap();
    let source = "export const value = 1;\n";
    std::fs::write(root.join("ignored.ts"), source).unwrap();

    let mut config: Value = serde_json::from_str(include_str!(
        "../../../packages/core/src/config-defaults-v1.json"
    ))
    .unwrap();
    config["repositoryRoot"] = json!(root);
    let pin = format!("sha256:{}", "a".repeat(64));
    // In v1, `.gitignore` matches the default `".git"` exclude substring and is
    // omitted from `candidates` by `repository_discovery`, while `README.txt`
    // and `ignored.ts` are in `candidates`.
    let discovery = json!({
        "files": [{
            "relPath": "ignored.ts",
            "absPath": root.join("ignored.ts"),
            "role": "source",
            "content": source,
        }],
        "candidates": [
            {
                "relPath": "README.txt",
                "language": "unknown",
                "selectionDecision": "excluded",
                "analysisOutcome": "not_applicable",
                "reason": "LEGACY_UNSUPPORTED_EXTENSION",
            },
            {
                "relPath": "ignored.ts",
                "language": "typescript",
                "selectionDecision": "selected",
                "reason": "SELECTED",
            },
        ],
    });
    let seed = json!({"schemaVersion": 1, "config": config, "workers": 1, "discovery": discovery});
    let (_, observed) = capture(&seed, Path::new(""), &pin, true, Some(&discovery), true).unwrap();
    let captured_request = &observed["request"];
    let manifest = &observed["analysisInputs"]["manifest"];

    // Unchanged physical tree succeeds with zero compiler binary present in bundle.
    revalidate_captured(captured_request, manifest, bundle.path(), &pin).unwrap();

    // Editing a Git-ignored selected source must fail closed.
    std::fs::write(root.join("ignored.ts"), "export const value = 2;\n").unwrap();
    assert!(revalidate_captured(captured_request, manifest, bundle.path(), &pin).is_err());
    std::fs::write(root.join("ignored.ts"), source).unwrap();
    revalidate_captured(captured_request, manifest, bundle.path(), &pin).unwrap();

    // Adding a brand-new Git-ignored file must fail closed.
    std::fs::write(root.join("extra.py"), "x = 1\n").unwrap();
    assert!(revalidate_captured(captured_request, manifest, bundle.path(), &pin).is_err());
    std::fs::remove_file(root.join("extra.py")).unwrap();
    revalidate_captured(captured_request, manifest, bundle.path(), &pin).unwrap();

    // Deleting a captured candidate must fail closed.
    std::fs::remove_file(root.join("README.txt")).unwrap();
    assert!(revalidate_captured(captured_request, manifest, bundle.path(), &pin).is_err());
}

fn validate_request(input: &Value) -> Result<bool> {
    if input["schemaVersion"] != 1 {
        return Err("unsupported preview protocol schema".into());
    }
    let config = &input["config"];
    if config.get("analysisProfile").is_some() || config["selectionMode"] == "qualified-static-v1" {
        return Err("qualified analysis is unavailable in the native preview".into());
    }
    let ConfigProjection::Parsed(parsed) = project_config(&config.to_string()) else {
        return Err("invalid analysis configuration".into());
    };
    if parsed.into_json() != *config || !Path::new(text(config, "repositoryRoot")?).is_absolute() {
        return Err("noncanonical analysis configuration".into());
    }
    if input["workers"] != "auto" && !matches!(input["workers"].as_u64(), Some(1..=8)) {
        return Err("invalid preview workers".into());
    }
    if input.get("operation").is_none() {
        return Ok(false);
    }
    if !matches!(
        input["operation"].as_str(),
        Some("capture" | "capture-partial")
    ) || input.as_object().map(|m| m.len()) != Some(4)
    {
        return Err("unexpected capture request".into());
    }
    Ok(true)
}

fn discover(
    root: &Path,
    config: &Value,
    compiler: &Path,
    artifact: &str,
    partial: bool,
    mixed: bool,
) -> Result<Value> {
    let descriptor = json!({
        "repositoryRoot":root, "config":{
            "version":config["version"], "include":config["include"], "exclude":config["exclude"],
            "migrationsDirs":config["migrationsDirs"], "languages":config.get("languages").cloned().unwrap_or(json!({})),
        }
    });
    let mode = if (partial || mixed)
        && cfg!(feature = "partial-rust")
        && config["version"] == 2
        && config["languages"]["rust"] == "on"
    {
        if partial {
            "--discover-partial-rust"
        } else {
            "--discover-ordinary-rust"
        }
    } else {
        "--discover-repository"
    };
    let mut discovery = run_compiler(compiler, root, mode, &descriptor, None)?;
    if discovery["executed"] != true || discovery["unsupported"] != json!([]) {
        return Err(format!(
            "native discovery refused: {}",
            discovery["unsupported"]
        ));
    }
    if discovery["request_descriptor_id"] != digest_canonical(&descriptor)?
        || discovery["producer_artifact_id"] != artifact
        || discovery["observation_scope"] != "native_ordinary_repository_discovery"
        || discovery["global_admission_inferred"] != false
    {
        return Err("unbound native discovery".into());
    }
    let files = discovery["files"]
        .as_array_mut()
        .ok_or("missing native discovery files")?;
    for file in files.iter_mut() {
        let rel = text(file, "relPath")?;
        let expected = rel
            .split('/')
            .fold(root.to_path_buf(), |path, part| path.join(part));
        let supplied = text(file, "absPath")?;
        let ordinary = supplied.strip_prefix("//?/").unwrap_or(supplied);
        if Path::new(ordinary) != expected {
            return Err("unexpected discovered source location".into());
        }
        file["absPath"] = json!(expected);
        if config["version"] == 1 {
            file.as_object_mut()
                .ok_or("invalid discovered file")?
                .remove("language");
        }
    }
    files.sort_by(|a, b| {
        a["relPath"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(b["relPath"].as_str().unwrap_or_default().encode_utf16())
    });
    let selected = files
        .iter()
        .filter_map(|file| file["relPath"].as_str())
        .map(|path| root.join(path))
        .collect::<BTreeSet<_>>();
    let candidates = discovery["candidates"]
        .as_array_mut()
        .ok_or("missing native discovery candidates")?;
    for candidate in candidates.iter_mut() {
        if candidate["selectionDecision"] == "excluded"
            && text(candidate, "relPath")?.ends_with(".rs")
        {
            candidate["language"] = json!("rust");
        }
    }
    let mixed = mixed && requires_workspace(config, &discovery);
    let mut dependencies = BTreeSet::new();
    let candidates = discovery["candidates"].clone();
    for probe in discovery["resolution_probes"]
        .as_array()
        .ok_or("missing resolution probes")?
    {
        if probe["operation"] == "file_exists" && probe["found"] == true {
            let path = text(probe, "path")?;
            let path = Path::new(path.strip_prefix("//?/").unwrap_or(path));
            if (partial || mixed) && !selected.contains(path) {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| "dependency outside repository")?;
                dependencies.insert(
                    relative
                        .to_str()
                        .ok_or("invalid dependency path")?
                        .replace('\\', "/"),
                );
            } else if !selected.contains(path)
                && path != root.join("package.json")
                && path != root.join("tsconfig.json")
            {
                return Err("physical resolver requires an uncaptured dependency".into());
            }
        }
    }
    let mut inventory = json!({"files":discovery["files"],"candidates":candidates});
    if partial || mixed {
        inventory["dependencies"] = json!(dependencies);
    }
    Ok(inventory)
}

fn capture(
    input: &Value,
    compiler: &Path,
    artifact: &str,
    sensitive: bool,
    previous: Option<&Value>,
    pinned: bool,
) -> Result<(CapturedSources, Value)> {
    let config = &input["config"];
    let path = Path::new(text(config, "repositoryRoot")?);
    let root = normal_root(path.canonicalize().map_err(|e| e.to_string())?)?;
    if root != path || !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err("expected canonical preview root".into());
    }
    // The request already carries discovery. Before extraction, re-read each
    // physical source and configuration and independently check the layout.
    // Re-run the compiler's full discovery before returning any result.
    let partial =
        input["operation"] == "capture-partial" || input["nativePreview"]["partial"] == true;
    let mixed = pinned
        && cfg!(feature = "partial-index")
        && !partial
        && config["version"] == 2
        && config["selectionMode"] == "globs-v1";
    let discovery = match previous {
        Some(discovery) => discovery.clone(),
        None => discover(&root, config, compiler, artifact, partial, mixed)?,
    };
    let mixed = mixed && requires_workspace(config, &discovery);
    if mixed && config.get("rust").is_some() {
        return Err("ordinary structural capture cannot supply configured Rust navigation".into());
    }
    let retained = if partial || mixed {
        crate::acquire::retain_mixed(&root, config, &discovery, sensitive, partial)?
    } else {
        retain_discovery(&root, config, &discovery, sensitive)?
    };
    let mut files = Vec::new();
    for file in discovery["files"]
        .as_array()
        .ok_or("missing capture files")?
    {
        let hash = manifest_digest(
            "analysis-input-content",
            &text(file, "content")?.replace("\r\n", "\n"),
        );
        files.push(json!({"path":file["relPath"],"role":file["role"],"contentHash":hash}));
    }
    // Binding the full compiler request covers manifest text and resolution
    // inputs in addition to the selected source contents.
    let mut identity = json!({"compiler":artifact,"input":digest_canonical(&json!(retained))?,"package":retained.package});
    if retained.multi_language() {
        if partial {
            identity["partial"] = json!(true);
        } else {
            identity["mixed"] = json!(true);
            identity["inventory"] = json!(digest_canonical(&discovery)?);
        }
        identity["layout"] = workspace::layout(&retained)?;
    }
    let roots = retained.roots.iter().collect::<BTreeSet<_>>();
    let mut settings = Vec::new();
    for (path, content) in &retained.files {
        if !roots.contains(path) {
            let path = Path::new(path)
                .strip_prefix(&root)
                .map_err(|e| e.to_string())?;
            settings.push(json!({"path":path,"contentHash":manifest_digest("analysis-input-content",&content.replace("\r\n","\n"))}));
        }
    }
    let manifest = json!({"config":config,"files":files,"configurationInputs":settings,"nativePreview":identity});
    let request = json!({"config":config,"workers":input["workers"],"discovery":discovery,
        "schemaVersion":1,"nativePreview":identity});
    Ok((
        retained,
        json!({"schemaVersion":1,"analysisInputs":{"domain":"analysis-input-manifest","manifest":manifest},"request":request}),
    ))
}

/// Serve one request from a private bundle with an explicitly selected
/// filesystem case mode. There is no fallback to another analyzer.
pub fn preview_protocol(input: &Value, bundle: &Path) -> Result<Value> {
    process(input, bundle, None)
}

fn read_case_mode(bundle: &Path) -> Result<bool> {
    let mode = bundle.join("case-mode");
    if !std::fs::symlink_metadata(&mode).is_ok_and(|m| m.is_file() && m.len() <= 24) {
        return Err("explicit case-mode file required".into());
    }
    match std::fs::read_to_string(mode).as_deref().map(str::trim) {
        Ok("case-sensitive") => Ok(true),
        Ok("case-insensitive") => Ok(false),
        _ => Err("explicit case-mode file required".into()),
    }
}

fn extract_observed(
    input: &Value,
    retained: &CapturedSources,
    observed: &Value,
    assets: &PreviewAssets,
    artifact: &str,
    pinned: bool,
) -> Result<Value> {
    let batch = if retained.multi_language() && retained.roots.is_empty() {
        None
    } else {
        let sdk_path = assets.sdk.write_temp_path()?;
        let batch = run_compiler(
            &assets.compiler,
            retained.root(),
            if retained.partial() {
                "--partial-index"
            } else if retained.mixed() {
                "--ordinary-mixed-index"
            } else if pinned {
                "--ordinary-index"
            } else {
                "--batch"
            },
            retained,
            Some(&sdk_path),
        )?;
        let sdk: Value =
            serde_json::from_slice(assets.sdk.as_bytes()).map_err(|e| e.to_string())?;
        binding::validate(&batch, retained, artifact, &sdk)?;
        Some(batch)
    };
    let layout = retained
        .multi_language()
        .then_some(&observed["request"]["nativePreview"]["layout"]);
    let (mut sidecar, _) = build_bound_sidecar(
        retained,
        batch.as_ref(),
        &assets.dialect,
        artifact,
        Some(&input["discovery"]),
        layout,
    )?;
    // The verified compiler batch and its digests keep their original bytes.
    // Resolve short identifiers only in the projection, across all producers.
    let ids = compose::EdgeIds::from_sidecar(&sidecar)?;
    let mut rows = if let Some(batch) = batch.as_ref() {
        let mut decoded = crate::CapturedBatch::deserialize(batch).map_err(|e| e.to_string())?;
        ids.apply_to_compiler(&mut decoded)?;
        if retained.partial() {
            // Binding has accounted for each diagnostic. Never promote this
            // batch to a successful ordinary compiler terminal.
            crate::project_rows(decoded, true)?
        } else {
            project_batch(decoded, true)?
        }
    } else {
        let root = crate::sidecar::structural_repository(retained)?;
        json!({"graph":{"nodes":[root],"edges":[]},"evidence":[],"claims":[]})
    };
    if retained.partial() {
        sidecar["partial"] = json!(true);
        if let Some(batch) = batch {
            sidecar["declarationOutlines"] = batch["declarations"].clone();
        }
    } else if retained.mixed() {
        sidecar["ordinaryMixed"] = json!(true);
        if !sidecar["discoveryLedger"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|e| e["selectionDecision"] == "selected" && e["analysisOutcome"] == "analyzed")
        }) {
            return Err("ordinary index has no analyzed sources".into());
        }
    }
    let repository = text(&sidecar["scope"], "repositoryIdentity")?;
    let unresolved = compose::structural(&mut rows, &sidecar, &ids)?;
    let workspace = if let Some(layout) = layout {
        workspace::project(repository, layout, &rows)?
    } else {
        workspace_projection(repository, retained.package.as_deref(), &rows)?
    };
    Ok(
        json!({"schemaVersion":1,"analysis":{"graph":rows["graph"],"evidence":rows["evidence"],"unresolvedReferences":unresolved},
        "discoveryLedger":sidecar["discoveryLedger"], "sidecar":sidecar,"workspaceProjection":workspace,
        "parallelism":{"requested":input["workers"],"used":1,"mode":"single"}}),
    )
}

pub(crate) fn process(input: &Value, bundle: &Path, pin: Option<&str>) -> Result<Value> {
    let capturing = validate_request(input)?;
    if (pin.is_none() || !cfg!(feature = "partial-index"))
        && (input["operation"] == "capture-partial" || input["nativePreview"]["partial"] == true)
    {
        return Err("partial index requires a pinned native compiler".into());
    }
    let assets = preview_assets(bundle)?;
    let sensitive = read_case_mode(bundle)?;
    let artifact = compiler_digest(&assets.compiler)?;
    if pin.is_some_and(|expected| expected != artifact) {
        return Err("native compiler does not match the CLI build".into());
    }
    let (retained, observed) = capture(
        input,
        &assets.compiler,
        &artifact,
        sensitive,
        input.get("discovery"),
        pin.is_some(),
    )?;
    if capturing {
        if pin.is_some() && compiler_digest(&assets.compiler)? != artifact {
            return Err("compiler changed during native capture".into());
        }
        return Ok(observed);
    }
    if observed["request"] != *input {
        return Err("CAPTURE_CHANGED_DURING_ANALYSIS".into());
    }
    let result = extract_observed(
        input,
        &retained,
        &observed,
        &assets,
        &artifact,
        pin.is_some(),
    )?;
    if capture(
        input,
        &assets.compiler,
        &artifact,
        sensitive,
        None,
        pin.is_some(),
    )?
    .1 != observed
        || compiler_digest(&assets.compiler)? != artifact
    {
        return Err("CAPTURE_CHANGED_DURING_ANALYSIS".into());
    }
    Ok(result)
}

/// Capture and extract an already-isolated private snapshot (such as a
/// materialized Git merge-base checkout) in a single pinned transaction.
/// Validates the SDK and compiler before discovery, runs `before_extract`
/// before invoking the compiler for extraction, and re-verifies retained
/// sources and the compiler digest afterward.
pub(crate) fn process_immutable_extract(
    input: &Value,
    bundle: &Path,
    pin: &str,
    before_extract: impl FnOnce(&Value) -> Result<()>,
) -> Result<(Value, Value)> {
    let capturing = validate_request(input)?;
    if !capturing || input["operation"] != "capture" {
        return Err("immutable extraction requires an ordinary capture request".into());
    }
    let assets = preview_assets(bundle)?;
    let sensitive = read_case_mode(bundle)?;
    let artifact = compiler_digest(&assets.compiler)?;
    if pin != artifact {
        return Err("native compiler does not match the CLI build".into());
    }
    let (retained, observed) = capture(input, &assets.compiler, &artifact, sensitive, None, true)?;
    before_extract(&observed)?;
    let extract_request = &observed["request"];
    let result = extract_observed(
        extract_request,
        &retained,
        &observed,
        &assets,
        &artifact,
        true,
    )?;
    if capture(
        extract_request,
        &assets.compiler,
        &artifact,
        sensitive,
        extract_request.get("discovery"),
        true,
    )?
    .1 != observed
        || compiler_digest(&assets.compiler)? != artifact
    {
        return Err("CAPTURE_CHANGED_DURING_ANALYSIS".into());
    }
    Ok((observed, result))
}

/// Re-read every captured source/configuration file and verify the complete
/// physical inventory outside `EXCLUDED` (independent of `.gitignore`) against
/// an already-bound ordinary pinned capture, without spawning the compiler.
pub(crate) fn revalidate_captured(
    captured_request: &Value,
    expected_manifest: &Value,
    bundle: &Path,
    pin: &str,
) -> Result<()> {
    let capturing = validate_request(captured_request)?;
    if capturing || captured_request["nativePreview"]["partial"] == true {
        return Err("revalidation requires an ordinary pinned capture".into());
    }
    if captured_request["nativePreview"]["compiler"] != pin
        || expected_manifest["nativePreview"] != captured_request["nativePreview"]
    {
        return Err("native capture binding changed".into());
    }
    let sensitive = read_case_mode(bundle)?;
    let discovery = captured_request
        .get("discovery")
        .ok_or("missing discovery in captured request")?;
    let (_, observed) = capture(
        captured_request,
        Path::new(""),
        pin,
        sensitive,
        Some(discovery),
        true,
    )?;
    if observed["request"] != *captured_request
        || observed["analysisInputs"]["manifest"] != *expected_manifest
    {
        return Err("CAPTURE_CHANGED_DURING_ANALYSIS".into());
    }
    let root = Path::new(text(&captured_request["config"], "repositoryRoot")?);
    let candidates = discovery["candidates"]
        .as_array()
        .ok_or("missing discovery candidates")?;
    verify_physical_inventory(root, &captured_request["config"], candidates)
}
