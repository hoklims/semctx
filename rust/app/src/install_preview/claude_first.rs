use super::claude_first_observation::{Admission, INVENTORY_ERROR, Observation, PLUGIN};
use super::host_error::{command_error, redact_error};
use super::ordinary_directory;
use rustix::fs::{Access, access};
use semctx_git_observation::command_output;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const ADD_MARKETPLACE: (&str, &[&str]) = (
    "add Semctx Claude marketplace",
    &[
        "plugin",
        "marketplace",
        "add",
        "hoklims/semctx@stable",
        "--scope",
        "user",
    ],
);
const INSTALL_PLUGIN: (&str, &[&str]) = (
    "install Semctx Claude plugin",
    &["plugin", "install", PLUGIN, "--scope", "user"],
);
const VERIFY: (&str, &[&str]) = ("verify Semctx Claude plugin", &["plugin", "list", "--json"]);

pub(super) fn run(
    root: &Path,
    paths: &[PathBuf],
    workspace: Value,
    version: &str,
    dry_run: bool,
    json_output: bool,
) -> Option<i32> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let profile = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR")?);
    let temporary = PathBuf::from(std::env::var_os("TMPDIR")?);
    let group = home.parent()?;
    let allowed_root = if cfg!(target_os = "macos") {
        Path::new("/private/tmp")
    } else {
        Path::new("/tmp")
    };
    if group == allowed_root
        || !group.starts_with(allowed_root)
        || profile.parent()? != group
        || temporary.parent()? != group
        || home == profile
        || home == temporary
        || profile == temporary
        || [&home, &profile, &temporary].iter().any(|path| {
            !ordinary_directory(path) || root.starts_with(path) || path.starts_with(root)
        })
    {
        return None;
    }
    let input = discover(paths)?;
    let executable = fs::canonicalize(&input).ok()?;
    let identity = host_identity(&executable)?;
    let roots = [root, home.as_path(), profile.as_path(), temporary.as_path()];
    let original_roots = roots.map(directory_identity);
    if original_roots.iter().any(Option::is_none) {
        return None;
    }
    let same_inputs = || {
        roots.map(directory_identity) == original_roots
            && discover(paths).as_ref() == Some(&input)
            && fs::canonicalize(&input).ok().as_ref() == Some(&executable)
            && host_identity(&executable) == Some(identity)
    };
    let observation = Observation {
        root,
        profile: &profile,
    };
    let compatibility: Value =
        serde_json::from_str(include_str!("../../../../compatibility.json")).ok()?;
    let expected = compatibility["hosts"]["claude"]["version"].as_str()?;
    if !check_version(&executable, &temporary, expected)? {
        return None;
    }
    let install = Install {
        root,
        workspace,
        version,
        host: &executable,
        dry_run,
    };
    let report = install.apply(&observation, same_inputs)?;
    if json_output {
        println!("{report:#}");
    } else {
        render_text(&report);
    }
    Some(i32::from(report["ok"] != true))
}

fn discover(paths: &[PathBuf]) -> Option<PathBuf> {
    paths
        .iter()
        .map(|directory| directory.join("claude"))
        .find(|path| {
            fs::metadata(path).is_ok_and(|entry| entry.is_file())
                && access(path, Access::EXEC_OK).is_ok()
        })
}

fn directory_identity(path: &Path) -> Option<(u64, u64)> {
    if !ordinary_directory(path) {
        return None;
    }
    let entry = fs::symlink_metadata(path).ok()?;
    entry.is_dir().then(|| (entry.dev(), entry.ino()))
}

fn host_identity(path: &Path) -> Option<(u64, u64, u64, i64, i64)> {
    let entry = fs::symlink_metadata(path).ok()?;
    entry.is_file().then(|| {
        (
            entry.dev(),
            entry.ino(),
            entry.size(),
            entry.ctime(),
            entry.ctime_nsec(),
        )
    })
}

fn check_version(executable: &Path, temporary: &Path, expected: &str) -> Option<bool> {
    let sandbox = tempfile::tempdir_in(temporary).ok()?;
    let profile = sandbox.path().join("profile");
    let home = sandbox.path().join("home");
    for path in [&profile, &home] {
        fs::create_dir(path).ok()?;
    }
    let output = command_output(
        Command::new(executable)
            .current_dir(&home)
            .env("HOME", &home)
            .env("CLAUDE_CONFIG_DIR", &profile)
            .env("TMPDIR", sandbox.path())
            .arg("--version"),
        Duration::from_secs(5),
        1024,
    )
    .ok()?;
    sandbox.close().ok()?;
    Some(
        output.status.success()
            && output.stderr.is_empty()
            && output.stdout == format!("{expected} (Claude Code)\n").as_bytes(),
    )
}

struct Install<'a> {
    root: &'a Path,
    workspace: Value,
    version: &'a str,
    host: &'a Path,
    dry_run: bool,
}

impl Install<'_> {
    fn apply(
        &self,
        observation: &Observation<'_>,
        same_inputs: impl Fn() -> bool,
    ) -> Option<Value> {
        if !same_inputs() {
            return None;
        }
        let (admission, evidence) = observation.first();
        match admission {
            Admission::Conflict(error) => {
                return Some(self.report("conflict", vec![], Some(error), false));
            }
            Admission::Failed(error) => {
                return Some(self.report("failed", vec![], Some(error), false));
            }
            Admission::OutsideScope => return None,
            Admission::First => (),
        }
        let mutation = [ADD_MARKETPLACE, INSTALL_PLUGIN];
        if self.dry_run {
            let steps = mutation
                .into_iter()
                .map(|command| step(command, "planned"))
                .collect();
            return Some(self.report("planned", steps, None, false));
        }
        if !same_inputs() || observation.first() != (Admission::First, evidence) {
            return Some(self.report("failed", vec![], Some(INVENTORY_ERROR), false));
        }
        let mut steps = Vec::new();
        for entry in mutation {
            if !same_inputs() || (entry == INSTALL_PLUGIN && !observation.added_marketplace()) {
                return Some(self.record_failure(steps, entry, INVENTORY_ERROR));
            }
            let mut command = Command::new(self.host);
            command.current_dir(self.root).args(entry.1).env(
                "CLAUDE_CODE_PLUGIN_KEEP_MARKETPLACE_ON_FAILURE",
                std::env::var_os("CLAUDE_CODE_PLUGIN_KEEP_MARKETPLACE_ON_FAILURE")
                    .unwrap_or_else(|| "1".into()),
            );
            let output = command_output(&mut command, Duration::from_secs(120), 2 * 1024 * 1024);
            if !matches!(&output, Ok(value) if value.status.success()) {
                return Some(self.record_failure(
                    steps,
                    entry,
                    &redact_error(&command_error(output)),
                ));
            }
            steps.push(step(entry, "ok"));
        }
        if let Some(error) = if same_inputs() {
            observation.verify(self.version)
        } else {
            Some("cannot inspect final Claude declarative plugin metadata safely".to_owned())
        } {
            return Some(self.record_failure(steps, VERIFY, &redact_error(&error)));
        }
        steps.push(step(VERIFY, "ok"));
        Some(self.report("installed", steps, None, true))
    }

    fn record_failure(&self, mut steps: Vec<Value>, entry: (&str, &[&str]), detail: &str) -> Value {
        let mut receipt = step(entry, "failed");
        receipt["detail"] = json!(detail);
        steps.push(receipt);
        self.report(
            "failed",
            steps,
            Some(&format!("{}: {detail}", entry.0)),
            true,
        )
    }

    fn report(&self, status: &str, steps: Vec<Value>, error: Option<&str>, applied: bool) -> Value {
        let mut claude = json!({
            "requested": true, "detected": true, "status": status, "restartRequired": status == "installed",
            "steps": steps, "version": null
        });
        if let Some(error) = error {
            claude["error"] = json!(error);
        }
        let next = match status {
            "conflict" => {
                "resolve the Claude Code marketplace conflict with 'claude plugin marketplace list --json', then re-run"
            }
            "failed" => "resolve the Claude Code command error above, then re-run",
            "planned" => "re-run without --dry-run to apply this plan",
            _ => "restart Claude Code so the refreshed plugin is loaded",
        };
        let mut workspace = self.workspace.clone();
        if error.is_some() && applied {
            workspace["next"] = json!(
                "repository setup was not applied because requested host installation did not converge"
            );
        }
        json!({
            "ok": matches!(status, "planned" | "installed"),
            "version": self.version, "dryRun": self.dry_run, "selection": "claude",
            "hosts": {
                "codex": { "requested": false,"detected": false,"status": "not-requested",
                    "restartRequired": false,"steps": [] },
                "claude": claude
            },
            "workspace": workspace, "next": [next, workspace["next"]]
        })
    }
}

fn step((action, command): (&str, &[&str]), status: &str) -> Value {
    let command = ["claude"]
        .into_iter()
        .chain(command.iter().copied())
        .collect::<Vec<_>>();
    json!({ "action": action, "status": status, "command": command })
}

pub(super) fn render_text(report: &Value) {
    let claude = &report["hosts"]["claude"];
    let status = claude["status"].as_str().unwrap_or_default();
    let mark = if matches!(status, "planned" | "installed") {
        "ok"
    } else {
        "!!"
    };
    let version = report["version"].as_str().unwrap_or_default();
    let root = report["workspace"]["root"].as_str().unwrap_or_default();
    println!("\nsemctx install  ·  v{version}");
    println!("  -- Codex    not-requested");
    println!("  {mark} Claude   {status}");
    if let Some(error) = claude["error"].as_str() {
        println!("             {error}");
    }
    for step in claude["steps"].as_array().into_iter().flatten() {
        let mark = match step["status"].as_str() {
            Some("failed") => "!!",
            Some("planned") => "··",
            _ => "ok",
        };
        println!(
            "      {mark} {}",
            step["action"].as_str().unwrap_or_default()
        );
    }
    println!("  ok Project  skipped {root}\n");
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
