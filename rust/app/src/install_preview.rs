#[cfg(all(
    any(target_os = "macos", all(target_os = "linux", target_arch = "aarch64")),
    feature = "claude-first-install-proof"
))]
mod claude_first;
#[cfg(all(
    any(target_os = "macos", all(target_os = "linux", target_arch = "aarch64")),
    feature = "claude-first-install-proof"
))]
mod claude_first_observation;
#[cfg(all(
    any(target_os = "macos", target_os = "linux"),
    feature = "codex-first-install-proof"
))]
mod codex_first;
#[cfg(all(
    any(target_os = "macos", target_os = "linux"),
    feature = "codex-first-install-proof"
))]
mod codex_first_cli;
#[cfg(all(
    any(target_os = "macos", target_os = "linux"),
    feature = "codex-first-install-proof"
))]
mod codex_first_observation;
#[cfg(any(
    all(
        any(target_os = "macos", all(target_os = "linux", target_arch = "aarch64")),
        feature = "claude-first-install-proof"
    ),
    all(
        any(target_os = "macos", target_os = "linux"),
        feature = "codex-first-install-proof"
    )
))]
mod host_error;

#[cfg(unix)]
use crate::readiness;
#[cfg(unix)]
use crate::setup_native;
use semctx_cli_args::parse_args;
#[cfg(unix)]
use semctx_git_observation::git_output;
use serde_json::{Value, json};
use std::ffi::OsString;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::ErrorKind;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

const HOSTS: [(&str, &str); 2] = [("codex", "Codex"), ("claude", "Claude Code")];

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    let dry_run = parsed.flag_bool("dry-run");
    let skip_setup = parsed.flag_bool("skip-setup");
    let json_output = parsed.flag_bool("json");
    if parsed.positionals() != ["install"]
        || (!json_output && std::io::IsTerminal::is_terminal(&std::io::stdout()))
        || (cfg!(windows) && (!skip_setup || !json_output && !dry_run))
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "host" | "root" | "dry-run" | "json" | "skip-setup"))
    {
        return None;
    }
    let package: Value =
        serde_json::from_str(include_str!("../../../apps/cli/package.json")).ok()?;
    let version = package["version"].as_str()?;
    let selection = match parsed.flag_string("host") {
        None if parsed.flags().iter().any(|(name, _)| *name == "host") => {
            return json_output.then(|| write_report(invalid_host(version, None)));
        }
        None => "auto",
        Some(host @ ("auto" | "all" | "codex" | "claude")) => host,
        Some(host) => return json_output.then(|| write_report(invalid_host(version, Some(host)))),
    };
    #[cfg(windows)]
    if !json_output && !matches!(selection, "auto" | "all") {
        return None;
    }
    let supplied_root = match parsed.flag_string("root") {
        Some(root) => Some(Path::new(root)),
        None if parsed.flags().iter().any(|(name, _)| *name == "root") => return None,
        None => None,
    };
    let requested = HOSTS.map(|(host, _)| matches!(selection, "auto" | "all") || selection == host);
    #[cfg(windows)]
    let inputs = crate::plugin_status::observe_windows_install_inputs(supplied_root, requested)?;
    #[cfg(windows)]
    let workspace = skipped_workspace(inputs.root())?;
    #[cfg(unix)]
    let workspace = {
        let root = match supplied_root {
            Some(root) => root.to_owned(),
            None => std::env::current_dir().ok()?,
        };
        if !ordinary_directory(&root) {
            return None;
        }
        let path = std::env::var_os("PATH")?;
        let paths = std::env::split_paths(&path);
        let paths = paths.map(search_directory).collect::<Option<Vec<_>>>()?;
        let workspace = if skip_setup {
            skipped_workspace(&root)?
        } else {
            workspace_report(&root, &paths)?
        };
        #[cfg(all(
            any(target_os = "macos", target_os = "linux"),
            feature = "codex-first-install-proof"
        ))]
        if dry_run
            && json_output
            && !skip_setup
            && workspace["status"] == "planned"
            && workspace["root"].as_str().map(Path::new) == Some(root.as_path())
            && (selection == "codex" || selection == "auto" && absent_on_path(&paths, "claude")?)
            && let Some(report) =
                codex_first_cli::plan(&root, &paths, &workspace, version, selection)
        {
            println!("{report:#}");
            return Some(0);
        }
        #[cfg(all(
            any(target_os = "macos", target_os = "linux"),
            feature = "codex-first-install-proof"
        ))]
        if selection == "all"
            && matches!(workspace["status"].as_str(), Some("planned" | "skipped"))
            && workspace["root"].as_str().map(Path::new) == Some(root.as_path())
            && absent_on_path(&paths, "claude")?
            && let Some(mut codex) =
                codex_first_cli::plan(&root, &paths, &workspace, version, "codex")
        {
            let mut report = missing_hosts(workspace, version, selection, dry_run, [false, true]);
            report["hosts"]["codex"] = codex["hosts"]["codex"].take();
            if json_output {
                return Some(write_report(report));
            }
            render_text(&report);
            return Some(1);
        }
        #[cfg(all(
            any(target_os = "macos", target_os = "linux"),
            feature = "codex-first-install-proof"
        ))]
        if selection == "codex" && skip_setup && !absent_on_path(&paths, "codex")? {
            return codex_first_cli::run(&root, &paths, workspace, version, dry_run, json_output);
        }
        #[cfg(all(
            any(target_os = "macos", all(target_os = "linux", target_arch = "aarch64")),
            feature = "claude-first-install-proof"
        ))]
        if selection == "claude" && skip_setup && !absent_on_path(&paths, "claude")? {
            return claude_first::run(&root, &paths, workspace, version, dry_run, json_output);
        }
        if workspace["status"] != "failed" {
            for ((host, _), requested) in HOSTS.into_iter().zip(requested) {
                if requested && !absent_on_path(&paths, host)? {
                    return None;
                }
            }
        }
        workspace
    };
    let report = missing_hosts(workspace, version, selection, dry_run, requested);
    if !json_output {
        #[cfg(windows)]
        inputs.require_current()?;
        render_text(&report);
        return Some(1);
    }
    let serialized = serde_json::to_string_pretty(&report).ok()?;
    #[cfg(windows)]
    inputs.require_current()?;
    println!("{serialized}");
    Some(1)
}

fn render_text(report: &Value) {
    let version = report["version"].as_str().unwrap_or_default();
    println!("\nsemctx install  ·  v{version}");
    for (host, label) in [("codex", "Codex"), ("claude", "Claude")] {
        let host = &report["hosts"][host];
        let status = host["status"].as_str().unwrap_or_default();
        let mark = match status {
            "installed" | "updated" | "migrated" | "planned" => "ok",
            status if status.starts_with("not-") => "--",
            _ => "!!",
        };
        let version = host["version"]
            .as_str()
            .filter(|value| !value.is_empty())
            .map_or_else(String::new, |value| format!(" ({value})"));
        println!("  {mark} {label:<8} {status}{version}");
        if let Some(error) = host["error"].as_str() {
            println!("             {error}");
        }
        for step in host["steps"].as_array().into_iter().flatten() {
            let mark = match step["status"].as_str() {
                Some("failed") => "!!",
                Some("planned" | "deferred") => "··",
                _ => "ok",
            };
            println!(
                "      {mark} {}",
                step["action"].as_str().unwrap_or_default()
            );
        }
    }
    let workspace = &report["workspace"];
    let mark = if workspace["status"] == "failed" {
        "!!"
    } else {
        "ok"
    };
    let status = workspace["status"].as_str().unwrap_or_default();
    let root = workspace["root"].as_str().unwrap_or_default();
    println!("  {mark} Project  {status} {root}");
    if let Some(error) = workspace["error"].as_str() {
        println!("             {error}");
    }
    println!();
    if report["ok"] != true {
        eprintln!("ERROR installation is incomplete (see the recovery step below)");
    } else if report["dryRun"] == true {
        println!("OK installation plan is ready");
    } else {
        println!("OK Semctx is ready");
    }
    for next in report["next"].as_array().into_iter().flatten() {
        println!("Next: {}", next.as_str().unwrap_or_default());
    }
}

fn missing_hosts(
    workspace: Value,
    version: &str,
    selection: &str,
    dry_run: bool,
    requested: [bool; HOSTS.len()],
) -> Value {
    let workspace_failed = workspace["status"] == "failed";
    let mut hosts = serde_json::Map::new();
    let mut next = Vec::new();
    if dry_run && !workspace_failed {
        next.push("re-run without --dry-run to apply this plan".to_owned());
    }
    for ((host, label), requested) in HOSTS.into_iter().zip(requested) {
        let status = if !requested {
            "not-requested"
        } else if workspace_failed || selection == "auto" {
            "not-detected"
        } else {
            "missing"
        };
        let mut report = json!({
            "requested": requested, "detected": false, "status": status,
            "restartRequired": false, "steps": []
        });
        if status == "missing" {
            report["error"] = json!(format!("{host} is not available on PATH"));
            next.push(format!(
                "install or update {label}, then re-run with --host {host}"
            ));
        }
        hosts.insert(host.to_owned(), report);
    }
    if hosts
        .values()
        .all(|report| report["status"] == "not-detected")
    {
        next.push("install Codex or Claude Code, then re-run 'semctx install'".to_owned());
    }
    if let Some(instruction) = workspace["next"].as_str() {
        next.push(instruction.to_owned());
    }
    json!({
        "ok": false, "version": version, "dryRun": dry_run, "selection": selection,
        "hosts": hosts, "workspace": workspace, "next": next
    })
}

fn write_report(report: Value) -> i32 {
    println!("{report:#}");
    1
}

fn invalid_host(version: &str, host: Option<&str>) -> Value {
    let message = host.map_or_else(
        || "--host requires auto|codex|claude|all".to_owned(),
        |value| format!("--host must be auto|codex|claude|all, got \"{value}\""),
    );
    json!({
        "ok": false, "version": version, "error": {
            "code": "INVALID_TASK_INPUT", "message": message,
            "details": { "host": host }
        }
    })
}

#[cfg(unix)]
fn ordinary_directory(path: &Path) -> bool {
    path.is_absolute()
        && readiness::ordinary_path(path)
        && fs::symlink_metadata(path).is_ok_and(|entry| entry.is_dir())
        && fs::canonicalize(path).is_ok_and(|canonical| canonical == path)
}

#[cfg(unix)]
fn search_directory(path: PathBuf) -> Option<PathBuf> {
    if ordinary_directory(&path) {
        return Some(path);
    }
    let system_directory = Path::new("/usr/bin");
    (path == Path::new("/bin")
        && ordinary_directory(system_directory)
        && fs::canonicalize(path).ok()? == system_directory)
        .then(|| system_directory.to_owned())
}

#[cfg(unix)]
fn absent_on_path(paths: &[PathBuf], name: &str) -> Option<bool> {
    for directory in paths {
        match fs::symlink_metadata(directory.join(name)) {
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Ok(_) => return Some(false),
            Err(_) => return None,
        }
    }
    Some(true)
}

fn skipped_workspace(root: &Path) -> Option<Value> {
    let next = format!(
        r#"run MCP semctx_setup (confirm:true) or 'semctx setup --root "{}"' when you want to prepare the repository"#,
        root.to_str()?
    );
    Some(json!({ "status": "skipped", "root": root, "next": next }))
}

#[cfg(unix)]
fn workspace_report(root: &Path, paths: &[PathBuf]) -> Option<Value> {
    let not_a_repository = || {
        json!({
            "status": "not-a-repository", "root": root,
            "next": "open a Git repository and run MCP semctx_setup (confirm:true) or 'semctx setup' once"
        })
    };
    if absent_on_path(paths, "git")? {
        return Some(not_a_repository());
    }
    let result = git_output(root, &["rev-parse", "--show-toplevel"], 16 * 1024).ok()?;
    if !result.status.success() {
        return result
            .stderr
            .starts_with(b"fatal: not a git repository")
            .then(not_a_repository);
    }
    if !result.stderr.is_empty() {
        return None;
    }
    let path = PathBuf::from(
        std::str::from_utf8(&result.stdout)
            .ok()?
            .trim_end_matches(['\r', '\n']),
    );
    if !path.is_absolute() || !readiness::ordinary_path(&path) {
        return None;
    }
    let arguments = [
        OsString::from("setup"),
        OsString::from("--root"),
        path.clone().into_os_string(),
        OsString::from("--json"),
        OsString::from("--dry-run"),
    ];
    let (report, code) = setup_native::json_report(&arguments)?;
    if code == 0 {
        return Some(json!({ "status": "planned", "root": path, "report": report }));
    }
    if report["kind"] != "setup_conflict" {
        return None;
    }
    let error = report["conflict"]["message"].as_str()?;
    let next = format!(
        r#"fix the reported issue, then run MCP semctx_setup (confirm:true) or 'semctx setup --root "{}"'"#,
        path.to_str()?
    );
    Some(
        json!({ "status": "failed", "root": path, "report": report, "error": error, "next": next }),
    )
}
