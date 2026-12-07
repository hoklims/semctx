use super::host_error::command_error;
use semctx_git_observation::command_output;
use serde_json::{Value, json};
use std::io;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const MARKETPLACE_URL: &str = "https://github.com/hoklims/semctx.git";
const PLUGIN: &str = "semctx-control@semctx-stable";
const ADD_MARKETPLACE: &[&str] = &[
    "plugin",
    "marketplace",
    "add",
    "hoklims/semctx",
    "--ref",
    "stable",
    "--json",
];
const ADD_PLUGIN: &[&str] = &["plugin", "add", PLUGIN, "--json"];
const VERIFY: &[&str] = &["plugin", "list", "--json"];
const INVENTORY_ERROR: &str = "cannot inspect Codex declarative plugin metadata safely";

pub(super) enum FirstInventory {
    Empty,
    ConflictingMarketplace,
    Other,
    Unreadable,
}

pub(super) struct Install<'a> {
    pub(super) root: &'a Path,
    pub(super) workspace: Value,
    pub(super) version: &'a str,
    pub(super) host: &'a Path,
    pub(super) dry_run: bool,
}

impl Install<'_> {
    pub(super) fn plan(&self) -> Value {
        let steps = vec![
            step("add Semctx Codex marketplace", ADD_MARKETPLACE, "planned"),
            step("install Semctx Codex plugin", ADD_PLUGIN, "planned"),
        ];
        self.report("planned", steps, None, true)
    }

    pub(super) fn run(
        self,
        mut inspect: impl FnMut() -> FirstInventory,
        check_marketplace: impl Fn(&str, &str) -> bool,
        check_install: impl FnOnce(&str, &str, &str) -> Option<String>,
        redact: impl Fn(&str) -> String,
    ) -> Option<Value> {
        let started = Instant::now();
        let admission = inspect();
        if let Some(report) = self.refused(admission)? {
            return Some(report);
        }
        if self.dry_run {
            return Some(self.plan());
        }
        let mut steps = Vec::new();
        if let Some(report) = self.refused(inspect())? {
            return Some(report);
        }
        if let Some(report) = self.refused(inspect())? {
            return Some(report);
        }
        for (action, command) in [
            ("add Semctx Codex marketplace", ADD_MARKETPLACE),
            ("install Semctx Codex plugin", ADD_PLUGIN),
        ] {
            let failure = if command == ADD_PLUGIN && !check_marketplace(MARKETPLACE_URL, "stable")
            {
                Some(INVENTORY_ERROR.to_owned())
            } else {
                match self.invoke(command, started) {
                    Ok(output) if output.status.success() => None,
                    other => Some(redact(&command_error(other))),
                }
            };
            let mut receipt = step(
                action,
                command,
                if failure.is_some() { "failed" } else { "ok" },
            );
            if let Some(detail) = failure {
                let error = if command == ADD_PLUGIN && detail != INVENTORY_ERROR {
                    format!("{detail}; the failure is not an active-cache lock")
                } else {
                    detail
                };
                receipt["detail"] = json!(error);
                steps.push(receipt);
                return Some(self.report(
                    "failed",
                    steps,
                    Some(format!("{action}: {error}")),
                    false,
                ));
            }
            steps.push(receipt);
        }
        let failure = self
            .verify(started)
            .or_else(|| check_install(MARKETPLACE_URL, "stable", self.version))
            .map(|error| redact(&error));
        let action = "verify Semctx Codex plugin";
        let mut receipt = step(
            action,
            VERIFY,
            if failure.is_some() { "failed" } else { "ok" },
        );
        if let Some(error) = failure {
            receipt["detail"] = json!(error);
            steps.push(receipt);
            return Some(self.report("failed", steps, Some(format!("{action}: {error}")), false));
        }
        steps.push(receipt);
        Some(self.report("installed", steps, None, true))
    }

    fn refused(&self, inventory: FirstInventory) -> Option<Option<Value>> {
        match inventory {
            FirstInventory::Empty => Some(None),
            FirstInventory::ConflictingMarketplace => Some(Some(
                self.report(
                    "conflict",
                    Vec::new(),
                    Some(
                        "Codex marketplace \"semctx-stable\" already points to another source"
                            .to_owned(),
                    ),
                    true,
                ),
            )),
            FirstInventory::Unreadable => Some(Some(self.report(
                "failed",
                Vec::new(),
                Some(INVENTORY_ERROR.to_owned()),
                true,
            ))),
            FirstInventory::Other => None,
        }
    }

    fn invoke(&self, args: &[&str], started: Instant) -> io::Result<Output> {
        let remaining = Duration::from_secs(240).saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "native installation time budget exhausted; installation state remains unverified",
            ));
        }
        let mut command = Command::new(self.host);
        command.current_dir(self.root).args(args);
        let budget = if args == VERIFY { 5 } else { 120 };
        command_output(
            &mut command,
            remaining.min(Duration::from_secs(budget)),
            2 * 1024 * 1024,
        )
    }

    fn verify(&self, started: Instant) -> Option<String> {
        let output = self.invoke(VERIFY, started);
        if !matches!(&output, Ok(value) if value.status.success()) {
            return Some(format!(
                "cannot inspect final Codex plugin state: {}",
                command_error(output)
            ));
        }
        let value = output.ok()?;
        let rows = serde_json::from_slice::<Value>(&value.stdout)
            .ok()
            .and_then(|value| value["installed"].as_array().cloned());
        let Some(rows) = rows else {
            return Some(format!(
                "cannot inspect final Codex plugin state: {}",
                command_error(Ok(value))
            ));
        };
        let row = rows.iter().find(|row| row["pluginId"] == PLUGIN);
        let Some(row) = row.filter(|row| row["installed"] == true) else {
            return Some("plugin is not installed".to_owned());
        };
        if row["enabled"] != true {
            return Some("plugin is installed but not enabled".to_owned());
        }
        if row["version"] != self.version {
            let version = row["version"].as_str().map_or_else(
                || {
                    row.get("version")
                        .map_or("undefined".to_owned(), ToString::to_string)
                },
                str::to_owned,
            );
            return Some(format!(
                "expected plugin v{}, found v{version}",
                self.version
            ));
        }
        None
    }

    fn report(
        &self,
        status: &str,
        steps: Vec<Value>,
        error: Option<String>,
        retain_workspace: bool,
    ) -> Value {
        let mut codex = json!({
            "requested": true, "detected": true, "status": status, "restartRequired": status == "installed",
            "steps": steps, "version": null
        });
        let mut next = Vec::new();
        if let Some(error) = error {
            let instruction = match status {
                "conflict" => {
                    "resolve the Codex marketplace conflict with 'codex plugin marketplace list --json', then re-run"
                }
                _ if error == INVENTORY_ERROR => {
                    "inspect Codex config.toml, system or managed policy, selected profiles, project overrides, marketplace manifests and plugin cache; resolve unsupported, malformed or linked metadata before retrying"
                }
                _ => "resolve the Codex command error above, then re-run",
            };
            let inventory_failed = error == INVENTORY_ERROR;
            codex["error"] = json!(error);
            if inventory_failed {
                codex["interfaceUnsupported"] = json!(false);
            }
            next.push(instruction);
        } else if self.dry_run {
            next.push("re-run without --dry-run to apply this plan");
        } else if status == "installed" {
            next.push("open a new Codex task so the refreshed plugin is loaded");
        }
        let mut workspace = self.workspace.clone();
        if !retain_workspace {
            workspace["next"] = json!(
                "repository setup was not applied because requested host installation did not converge"
            );
        }
        next.extend(workspace["next"].as_str());
        json!({
            "ok": matches!(status, "planned" | "installed"),
            "version": self.version, "dryRun": self.dry_run, "selection": "codex",
            "hosts": { "codex": codex, "claude": { "requested": false, "detected": false,
                "status": "not-requested", "restartRequired": false, "steps": [] } },
            "workspace": workspace, "next": next
        })
    }
}

fn step(action: &str, command: &[&str], status: &str) -> Value {
    let command = ["codex"]
        .into_iter()
        .chain(command.iter().copied())
        .collect::<Vec<_>>();
    json!({ "action": action, "status": status, "command": command })
}
