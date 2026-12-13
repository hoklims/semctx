//! Private comparison path for the native compiler. Never selected by distribution builds.
//! This is an ordinary observation, not an admission for qualified-static-v1.
use crate::{
    CapturedSources,
    acquire::{normal_root, retain_discovery},
    analyze::run_compiler,
    preview::{compiler_digest, preview_assets, workspace_projection},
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

type Result<T> = std::result::Result<T, String>;

fn bytes_id(text: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text.as_bytes()))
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
    if input["operation"] != "capture" || input.as_object().map(|m| m.len()) != Some(4) {
        return Err("unexpected capture request".into());
    }
    Ok(true)
}

fn discover(root: &Path, config: &Value, compiler: &Path, artifact: &str) -> Result<Value> {
    let descriptor = json!({
        "repositoryRoot":root, "config":{
            "version":config["version"], "include":config["include"], "exclude":config["exclude"],
            "migrationsDirs":config["migrationsDirs"], "languages":config.get("languages").cloned().unwrap_or(json!({})),
        }
    });
    let mut discovery = run_compiler(compiler, root, "--discover-repository", &descriptor, None)?;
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
        .as_array()
        .ok_or("missing native discovery candidates")?;
    for probe in discovery["resolution_probes"]
        .as_array()
        .ok_or("missing resolution probes")?
    {
        if probe["operation"] == "file_exists" && probe["found"] == true {
            let path = text(probe, "path")?;
            let path = Path::new(path.strip_prefix("//?/").unwrap_or(path));
            if !selected.contains(path)
                && path != root.join("package.json")
                && path != root.join("tsconfig.json")
            {
                return Err("physical resolver requires an uncaptured dependency".into());
            }
        }
    }
    Ok(json!({"files":discovery["files"],"candidates":candidates}))
}

fn capture(
    input: &Value,
    compiler: &Path,
    artifact: &str,
    sensitive: bool,
    previous: Option<&Value>,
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
    let discovery = match previous {
        Some(discovery) => discovery.clone(),
        None => discover(&root, config, compiler, artifact)?,
    };
    let retained = retain_discovery(&root, config, &discovery, sensitive)?;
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
    let identity = json!({"compiler":artifact,"input":digest_canonical(&json!(retained))?});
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
    let capturing = validate_request(input)?;
    let assets = preview_assets(bundle)?;
    let sensitive = match std::fs::read_to_string(bundle.join("case-mode"))
        .as_deref()
        .map(str::trim)
    {
        Ok("case-sensitive") => true,
        Ok("case-insensitive") => false,
        _ => return Err("explicit case-mode file required".into()),
    };
    let artifact = compiler_digest(&assets.compiler)?;
    let (retained, observed) = capture(
        input,
        &assets.compiler,
        &artifact,
        sensitive,
        input.get("discovery"),
    )?;
    if capturing {
        return Ok(observed);
    }
    if observed["request"] != *input {
        return Err("CAPTURE_CHANGED_DURING_ANALYSIS".into());
    }
    let batch = run_compiler(
        &assets.compiler,
        retained.root(),
        "--batch",
        &retained,
        Some(&assets.sdk),
    )?;
    let sdk: Value =
        serde_json::from_slice(&std::fs::read(&assets.sdk).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    binding::validate(&batch, &retained, &artifact, &sdk)?;
    let rows = project_batch(
        crate::CapturedBatch::deserialize(&batch).map_err(|e| e.to_string())?,
        true,
    )?;
    let (sidecar, _) = build_bound_sidecar(
        &retained,
        &batch,
        &assets.dialect,
        &artifact,
        Some(&input["discovery"]),
    )?;
    let repository = text(&sidecar["scope"], "repositoryIdentity")?;
    let workspace = workspace_projection(repository, retained.package.as_deref(), &rows)?;
    if compiler_digest(&assets.compiler)? != artifact
        || capture(input, &assets.compiler, &artifact, sensitive, None)?.1 != observed
    {
        return Err("CAPTURE_CHANGED_DURING_ANALYSIS".into());
    }
    Ok(
        json!({"schemaVersion":1,"analysis":{"graph":rows["graph"],"evidence":rows["evidence"],"unresolvedReferences":[]},
        "discoveryLedger":sidecar["discoveryLedger"], "sidecar":sidecar,"workspaceProjection":workspace,
        "parallelism":{"requested":input["workers"],"used":1,"mode":"single"}}),
    )
}
