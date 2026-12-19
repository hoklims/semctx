use super::{discover, plan_fresh, read_regular, selection};
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::Path;

pub(crate) enum Failure {
    ConfigInvalid,
    Unsupported,
    #[cfg(feature = "native-only")]
    Store,
}

pub(crate) fn report(
    root: &Path,
    confirm: bool,
    polyglot: bool,
    allow_publication: impl Fn() -> bool,
) -> Result<Value, Failure> {
    let workspace = root.join(".semctx");
    if !check_workspace_entries(root)? {
        return fresh_report(root, confirm, polyglot, allow_publication);
    }
    let config_file = workspace.join("config.json");
    if !present(&config_file, false)? {
        return Err(Failure::Unsupported);
    }
    let source = read_regular(&config_file, 1024 * 1024).map_err(|_| Failure::ConfigInvalid)?;
    let ConfigProjection::Parsed(parsed) = project_config(&source) else {
        return Err(Failure::ConfigInvalid);
    };
    if polyglot && parsed.version() == ConfigVersion::V1 {
        return Ok(polyglot_v1_refusal(root));
    }
    if confirm {
        #[cfg(feature = "native-only")]
        return confirmed_report(super::write::run_setup_after_confirmation_with_polyglot(
            root.to_path_buf(),
            json!(1),
            polyglot,
            allow_publication,
        ));
        #[cfg(not(feature = "native-only"))]
        return Err(Failure::Unsupported);
    }
    if polyglot || parsed.version() != ConfigVersion::V1 {
        return Err(Failure::Unsupported);
    }
    let ConfigProjection::Parsed(default) =
        project_config(include_str!("../../../assets/config-defaults-v1.json"))
    else {
        return Err(Failure::Unsupported);
    };
    let mut existing = parsed.into_json();
    existing
        .as_object_mut()
        .ok_or(Failure::ConfigInvalid)?
        .shift_remove("repositoryRoot");
    if existing != default.into_json() {
        return Err(Failure::Unsupported);
    }
    let gitignore = root.join(".gitignore");
    if present(&gitignore, false)? {
        read_regular(&gitignore, 1024 * 1024).map_err(|_| Failure::ConfigInvalid)?;
    }
    semctx_index_publication::observe_empty_model(root).map_err(|_| Failure::Unsupported)?;
    let scope = selection(&discover(root).map_err(|_| Failure::Unsupported)?)["scope"].clone();
    Ok(preflight(root, true, scope))
}

fn fresh_report(
    root: &Path,
    confirm: bool,
    polyglot: bool,
    allow_publication: impl FnOnce() -> bool,
) -> Result<Value, Failure> {
    let (plan, exit) = plan_fresh(root, polyglot).ok_or(Failure::Unsupported)?;
    if exit != 0 {
        return Err(Failure::ConfigInvalid);
    }
    if !confirm {
        return Ok(preflight(root, false, plan["scope"].clone()));
    }
    #[cfg(feature = "native-only")]
    {
        confirmed_report(super::write::run_setup_after_confirmation_with_polyglot(
            root.to_path_buf(),
            json!(1),
            polyglot,
            allow_publication,
        ))
    }
    #[cfg(not(feature = "native-only"))]
    {
        let _ = allow_publication;
        Err(Failure::Unsupported)
    }
}

#[cfg(feature = "native-only")]
fn confirmed_report(result: Option<(Value, i32)>) -> Result<Value, Failure> {
    let (mut report, _) = result.ok_or(Failure::Unsupported)?;
    if report["kind"] != "setup" {
        return Err(Failure::Store);
    }
    let fields = report.as_object_mut().ok_or(Failure::Store)?;
    fields.shift_remove("preset");
    fields.shift_remove("parallelism");
    Ok(report)
}

pub(crate) fn check_workspace_entries(root: &Path) -> Result<bool, Failure> {
    let workspace = root.join(".semctx");
    if !present(&workspace, true)? {
        return Ok(false);
    }
    present(&workspace.join("context-packs"), true)?;
    for name in [
        "config.json",
        "semctx.db",
        "verification-state.json",
        "semctx.db-wal",
        "semctx.db-shm",
        "semctx.db-journal",
    ] {
        present(&workspace.join(name), false)?;
    }
    Ok(true)
}

fn present(path: &Path, directory: bool) -> Result<bool, Failure> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if (directory && metadata.is_dir()) || (!directory && metadata.is_file()) => {
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        _ => Err(Failure::ConfigInvalid),
    }
}

fn preflight(root: &Path, initialized: bool, scope: Value) -> Value {
    let message = if initialized {
        "Workspace already has .semctx/. Preflight only — no writes. After the user explicitly authorises writes, re-call semctx_setup with confirm:true to re-index and re-validate (idempotent; does not overwrite authored .sem files or an existing config). Do not auto-follow this response as a write."
    } else {
        "Workspace is not initialized. Preflight only — no writes. After the user explicitly authorises writes, re-call semctx_setup with confirm:true to write .semctx/, scaffold semantic files, and build the deterministic index. Do not auto-follow this response as a write. No global semctx package install is required when using the plugin MCP."
    };
    json!({
        "schemaVersion": 1,
        "kind": "setup_preflight",
        "scope": scope,
        "repositoryRoot": root,
        "initialized": initialized,
        "confirmRequired": true,
        "requiresUserAuthorization": true,
        "message": message,
        "next": {"tool":"semctx_setup", "arguments":{"repositoryRoot":root}},
    })
}

pub(super) fn polyglot_v1_refusal(root: &Path) -> Value {
    json!({
        "schemaVersion": 1,
        "kind": "setup_refused",
        "repositoryRoot": root,
        "reasonCode": "POLYGLOT_REQUIRES_CONFIG_V2",
        "reason": "polyglot does not overwrite an existing v1 config; migrate .semctx/config.json explicitly to config version 2",
        "configVersion": 1,
        "polyglot": true,
        "alreadyInitialized": true,
        "setupReady": false,
        "analysisReady": false,
        "verdict": "SETUP_REFUSED",
        "nextSteps": [
            "Open .semctx/config.json and migrate to config version 2 (polyglot / glob selection), or remove .semctx/ and re-run setup with polyglot on a fresh workspace",
            "Do not pass polyglot:true against a v1 workspace expecting an in-place overwrite",
            "After migration, re-run setup without expecting config overwrite of authored .sem files",
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::{Failure, report};
    use std::fs;

    #[test]
    fn confirmed_fresh_mcp_setup_enforces_preflight_guards_before_writing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("packages/core/src")).expect("create packages");
        fs::write(
            root.join("package.json"),
            "{\"workspaces\":[\"packages/*[!a]*src\"]}\n",
        )
        .expect("write package.json");

        let result = report(root, true, true, || true);
        assert!(
            matches!(result, Err(Failure::ConfigInvalid)),
            "expected ConfigInvalid when fresh confirmed MCP setup sees an unsupported glob"
        );
        assert!(
            !root.join(".semctx").exists(),
            "confirmed MCP setup must not write .semctx when preflight refuses"
        );
    }
}
