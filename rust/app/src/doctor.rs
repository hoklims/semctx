use crate::{index_read, mcp_dispatch::cli_compatibility, readiness};
use semctx_cli_args::parse_args;
use semctx_config_projection::{ConfigProjection, project_config};
use semctx_index_snapshot::{ReadinessError, read_checkpointed_index_summary};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const VERSION: &str = env!("SEMCTX_CLI_VERSION");

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&tokens);
    if parsed.positionals() != ["doctor"]
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let root = match parsed.flag_string("root") {
        Some(path) if path.is_empty() || path.starts_with('-') => return None,
        Some(path) => PathBuf::from(path),
        None => std::env::current_dir().ok()?,
    };
    if !readiness::ordinary_path(&root) || !root.metadata().ok()?.is_dir() {
        return None;
    }
    let mut checks = vec![check("cli", true, format!("semctx {VERSION}"))];
    checks.extend(workspace_checks(&root)?);
    checks.push(check(
        "runtime",
        true,
        format!(
            "rust native ({}/{})",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    ));
    let healthy = checks.iter().all(|check| check["ok"] == true);
    let global_cli = cli_compatibility::doctor_report(VERSION)?;
    if parsed.flag_bool("json") {
        let report = json!({"healthy": healthy, "version": VERSION, "cliCompatibility": global_cli, "checks": checks});
        println!("{report:#}");
    } else {
        render_text(&checks, &global_cli, healthy)?;
    }
    Some(if healthy { 0 } else { 1 })
}

fn check(name: &str, ok: bool, detail: impl Into<String>) -> Value {
    json!({"name": name, "ok": ok, "detail": detail.into()})
}

fn workspace_checks(root: &Path) -> Option<Vec<Value>> {
    let workspace = root.join(".semctx");
    if !directory(&workspace)? {
        return Some(vec![check("workspace", false, "run 'semctx init'")]);
    }
    let config_file = workspace.join("config.json");
    if !ordinary_file(&config_file)? {
        return Some(vec![check("workspace", false, "run 'semctx init'")]);
    }
    directory(&workspace.join("context-packs"))?;
    ordinary_file(&workspace.join("verification-state.json"))?;
    ordinary_file(&workspace.join("semctx.db"))?;
    let mut checks = vec![check("workspace", true, ".semctx/ present")];
    let bytes = fs::read_to_string(config_file).ok()?;
    if serde_json::from_str::<Value>(&bytes).is_err() {
        checks.push(check(
            "config",
            false,
            "SemctxError: config.json is not valid JSON",
        ));
        return Some(checks);
    }
    let ConfigProjection::Parsed(config) = project_config(&bytes) else {
        return None;
    };
    checks.push(check("config", true, "config.json valid"));
    let (count, claims, stamp) = match read_checkpointed_index_summary(root) {
        Ok(summary) => summary,
        Err(ReadinessError::RepoNotIndexed) => {
            let location = root.components().collect::<PathBuf>();
            let location = if location.as_os_str().is_empty() {
                ".".into()
            } else {
                location
            };
            checks.push(index_check("blocked", format!(
                "SemctxError: repository index is absent at {}; run MCP semctx_setup (confirm:true) or 'semctx setup' first",
                location.display()
            )));
            return Some(checks);
        }
        Err(_) => return None,
    };
    let health = index_read::mcp_index_health(root)
        .or_else(|| index_read::doctor_staged_sql_health(root, config.into_json()))
        .or_else(|| crate::index_repository::health::observe(root).ok())?;
    let freshness = health["freshness"]["verdict"].as_str()?;
    let binding = health["binding"]["status"].as_str()?;
    let coverage = health["coverage"]["status"].as_str()?;
    let status = match (
        binding,
        health["freshness"]["canRunHighRiskControl"].as_bool()?,
        coverage,
    ) {
        ("valid", true, "complete") => "healthy",
        ("valid", true, "partial") => "degraded",
        _ => "blocked",
    };
    let reasons = health["freshness"]["reasons"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()?;
    let suffix = if reasons.is_empty() {
        String::new()
    } else {
        format!("; {}", reasons.join(", "))
    };
    checks.push(index_check(status, format!(
        "{count} nodes, {claims} claims (indexed {stamp}); binding {binding}, freshness {freshness}, coverage {coverage}{suffix}"
    )));
    Some(checks)
}

fn index_check(status: &str, detail: String) -> Value {
    json!({"name": "index", "ok": status == "healthy", "status": status, "detail": detail})
}

fn directory(path: &Path) -> Option<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Some(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(false),
        _ => None,
    }
}

fn ordinary_file(path: &Path) -> Option<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Some(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(false),
        _ => None,
    }
}

fn render_text(checks: &[Value], global: &Value, healthy: bool) -> Option<()> {
    let color = index_read::color_enabled();
    let paint = |text, code| index_read::paint(text, code, color);
    println!("\n{}", paint("Doctor", 1));
    for check in checks {
        let mark = if check["ok"] == true {
            paint("ok ", 32)
        } else if check["status"] == "degraded" {
            paint("warn", 33)
        } else {
            paint("bad", 31)
        };
        println!(
            "  [{mark}] {:<10} {}",
            check["name"].as_str()?,
            paint(check["detail"].as_str()?, 2)
        );
    }
    let (mark, detail) = if global["compatible"] == true {
        let version = global["version"].as_str().unwrap_or("unknown");
        let detail = global["path"]
            .as_str()
            .map_or_else(|| version.to_owned(), |path| format!("{version} ({path})"));
        (paint("ok  ", 32), detail)
    } else {
        (
            paint("warn", 33),
            format!(
                "{}; {}",
                global["reason"].as_str()?,
                global["upgradeCommand"].as_str()?
            ),
        )
    };
    println!("  [{mark}] global cli {}\n", paint(&detail, 2));
    if healthy {
        println!("{} workspace healthy", paint("OK", 32));
    } else {
        eprintln!("{} workspace has issues (see above)", paint("ERROR", 31));
    }
    Some(())
}
