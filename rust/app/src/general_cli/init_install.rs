use super::{emit_error, ensure_real_dir, print_json, resolve_root, write_atomic_regular};
use crate::index_repository;
use semctx_cli_args::ParsedArgs;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const GITHUB_ACTION_WORKFLOW: &str = concat!(
    r#"name: semctx-verify

on:
  pull_request:

permissions:
  contents: read

jobs:
  verify:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: hoklims/semctx/packages/github-action@v"#,
    env!("SEMCTX_CLI_VERSION"),
    r#"
        with:
          base: ${{ github.event.pull_request.base.sha }}
          head: ${{ github.sha }}
"#
);

const CLAUDE_SETTINGS_SNIPPET: &str = r#"{
  "mcpServers": {
    "semctx": {
      "command": "semctx-mcp"
    }
  }
}
"#;

const DEVCONTAINER_SNIPPET: &str = r#"{
  "name": "semctx",
  "postCreateCommand": "npm install -g semctx"
}
"#;

pub(super) fn run_init(args: &ParsedArgs<'_>) -> Option<i32> {
    run_init_inner(args, false, false)
}

fn run_init_inner(args: &ParsedArgs<'_>, allow_plain: bool, silent: bool) -> Option<i32> {
    let dry_run = args.flag_bool("dry-run");
    let force = args.flag_bool("force");
    let polyglot = args.flag_bool("polyglot");
    let track_semantic = args.flag_bool("track-semantic");
    let preset = args.flag_string("preset");
    let preset_github_claude = preset == Some("github-claude");
    let with_gha = args.flag_bool("with-github-action") || preset_github_claude;
    let with_claude = args.flag_bool("with-claude-code") || preset_github_claude;
    let with_devcontainer = args.flag_bool("with-devcontainer");
    if !allow_plain
        && !dry_run
        && !force
        && !polyglot
        && !track_semantic
        && preset.is_none()
        && !with_gha
        && !with_claude
        && !with_devcontainer
    {
        return None;
    }
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };

    let blocking_rules = json!([
        {
            "id": "invariant-needs-test",
            "description": "A change touching an invariant-constrained symbol must be covered by a test.",
            "when": "invariant_touched_without_test",
            "severity": "block",
            "tier": "strict"
        },
        {
            "id": "critical-contract-needs-test",
            "description": "A change to a critical exported contract (tagged `critical`/`security`) must be covered by a test.",
            "when": "critical_contract_changed_without_test",
            "severity": "block",
            "tier": "strict"
        },
        {
            "id": "security-needs-verification",
            "description": "A security-surface change needs an explicit verification.",
            "when": "security_surface_without_verification",
            "severity": "block",
            "tier": "strict"
        },
        {
            "id": "contract-needs-test",
            "description": "A change to an exported contract should be covered by a contract test.",
            "when": "contract_changed_without_test",
            "severity": "warn",
            "tier": "advisory"
        },
        {
            "id": "contradiction-unresolved",
            "description": "An unresolved contradiction in touched sources should be surfaced.",
            "when": "contradiction_unresolved",
            "severity": "warn",
            "tier": "advisory"
        }
    ]);

    let is_polyglot = polyglot || preset == Some("polyglot");
    let selection = crate::init::workspaces::init_workspace_selection(&root, is_polyglot);
    if !selection.cargo_diagnostics.is_empty() {
        return Some(emit_error(
            "CONFIG_INVALID",
            selection.cargo_diagnostics.join("; "),
        ));
    }
    let mut exclude_globs: Vec<String> = if is_polyglot {
        vec![
            "node_modules".to_owned(),
            "dist".to_owned(),
            "**/target/**".to_owned(),
            ".git".to_owned(),
            ".semctx".to_owned(),
            "coverage".to_owned(),
        ]
    } else {
        vec![
            "node_modules".to_owned(),
            "dist".to_owned(),
            ".semctx".to_owned(),
            ".git".to_owned(),
            "coverage".to_owned(),
        ]
    };
    for pattern in selection.exclude {
        if !exclude_globs.contains(&pattern) {
            exclude_globs.push(pattern);
        }
    }
    let config = if is_polyglot {
        json!({
            "version": 2,
            "selectionMode": "globs-v1",
            "include": selection.include,
            "exclude": exclude_globs,
            "docsDirs": ["docs"],
            "migrationsDirs": ["migrations"],
            "testGlobs": ["**/*.test.ts", "**/*.spec.ts", "test/**/*.ts", "tests/**/*.py", "tests/**/*.rs"],
            "semanticProvider": "none",
            "blockingRules": blocking_rules,
            "languages": {
                "typescript": "on",
                "javascript": "on",
                "python": "on",
                "rust": "on",
                "sql": "on",
                "markdown": "on"
            }
        })
    } else {
        json!({
            "version": 1,
            "include": selection.include,
            "exclude": exclude_globs,
            "docsDirs": ["docs"],
            "migrationsDirs": ["migrations"],
            "testGlobs": ["**/*.test.ts", "**/*.spec.ts", "test/**/*.ts"],
            "semanticProvider": "none",
            "blockingRules": blocking_rules
        })
    };

    let gitignore_path = root.join(".gitignore");
    let existing_gi = fs::read_to_string(&gitignore_path).unwrap_or_default();
    let (next_gi, gi_changed) = if track_semantic {
        crate::init::gitignore::compute_gitignore(&existing_gi)
    } else {
        crate::init::gitignore::compute_gitignore_preserving_ignore_all(&existing_gi)
    };
    let should_write_gi = !gitignore_path.exists() || gi_changed;

    let mut planned: Vec<String> = vec![".semctx/config.json".to_owned()];
    if should_write_gi {
        planned.push(".gitignore".to_owned());
    }
    if with_gha {
        planned.push(".github/workflows/semctx.yml".to_owned());
    }
    if with_claude {
        planned.push(".claude/mcp.json".to_owned());
    }
    if with_devcontainer {
        planned.push(".devcontainer/devcontainer.json".to_owned());
    }

    if dry_run {
        if args.flag_bool("json") {
            return Some(print_json(&json!({
                "initialized": false,
                "dryRun": true,
                "preset": preset,
                "polyglot": polyglot,
                "plannedFiles": planned,
                "config": config,
            })));
        }
        println!("Dry run — planned files:");
        for file in &planned {
            println!("  {file}");
        }
        return Some(0);
    }

    let workspace = root.join(".semctx");
    if let Err(error) = ensure_real_dir(&workspace) {
        return Some(emit_error("IO_ERROR", error.to_string()));
    }
    let config_path = workspace.join("config.json");
    let already = config_path.exists();
    if !already || force {
        let bytes = serde_json::to_vec_pretty(&config).unwrap_or_default();
        if let Err(error) = write_atomic_regular(&config_path, &bytes) {
            return Some(emit_error("IO_ERROR", error.to_string()));
        }
    }
    if should_write_gi && let Err(error) = write_atomic_regular(&gitignore_path, next_gi.as_bytes())
    {
        return Some(emit_error("IO_ERROR", error.to_string()));
    }
    if with_gha {
        let target = root.join(".github/workflows/semctx.yml");
        if (!target.exists() || force)
            && let Err(error) = write_atomic_regular(&target, GITHUB_ACTION_WORKFLOW.as_bytes())
        {
            return Some(emit_error("IO_ERROR", error.to_string()));
        }
    }
    if with_claude {
        let target = root.join(".claude/mcp.json");
        if (!target.exists() || force)
            && let Err(error) = write_atomic_regular(&target, CLAUDE_SETTINGS_SNIPPET.as_bytes())
        {
            return Some(emit_error("IO_ERROR", error.to_string()));
        }
    }
    if with_devcontainer {
        let target = root.join(".devcontainer/devcontainer.json");
        if (!target.exists() || force)
            && let Err(error) = write_atomic_regular(&target, DEVCONTAINER_SNIPPET.as_bytes())
        {
            return Some(emit_error("IO_ERROR", error.to_string()));
        }
    }
    if !silent {
        if args.flag_bool("json") {
            return Some(print_json(&json!({
                "initialized": true,
                "alreadyInitialized": already,
                "root": root.to_string_lossy().replace('\\', "/"),
                "preset": preset,
                "polyglot": polyglot,
                "config": config,
            })));
        }
        println!("OK initialised .semctx/ at {}", root.display());
    }
    Some(0)
}

pub(super) fn run_setup(args: &ParsedArgs<'_>) -> Option<i32> {
    run_setup_inner(args, false, false)
}

fn run_setup_inner(args: &ParsedArgs<'_>, allow_plain: bool, silent: bool) -> Option<i32> {
    let init_code = run_init_inner(args, allow_plain, true)?;
    if init_code != 0 || args.flag_bool("dry-run") {
        return Some(init_code);
    }
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };
    match index_repository::index_for_setup(&root, json!("auto")) {
        Ok(outcome) => {
            if !silent {
                if args.flag_bool("json") {
                    return Some(print_json(&json!({
                        "setup": true,
                        "preset": args.flag_string("preset"),
                        "index": outcome.payload,
                        "selection": outcome.selection,
                        "scope": outcome.scope,
                    })));
                }
                println!(
                    "OK setup complete ({} nodes indexed)",
                    outcome.payload["nodes"].as_u64().unwrap_or(0)
                );
            }
            Some(0)
        }
        Err(error) => Some(emit_error("INDEX_ERROR", error.to_string())),
    }
}

fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH")?;
    let candidates: Vec<String> = if cfg!(windows) {
        vec![
            format!("{binary}.exe"),
            format!("{binary}.cmd"),
            format!("{binary}.bat"),
            binary.to_owned(),
        ]
    } else {
        vec![binary.to_owned()]
    };
    for dir in std::env::split_paths(&path_env).filter(|d| d.is_absolute()) {
        for name in &candidates {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

const PLUGIN_LIST: &[&str] = &["plugin", "list", "--json"];
const CODEX_PLUGIN: &str = "semctx-control@semctx-stable";
const CLAUDE_PLUGIN: &str = "semctx@semctx-stable";

fn host_command(program: &Path) -> Command {
    if cfg!(windows)
        && program
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
    {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c"]).arg(program);
        cmd
    } else {
        Command::new(program)
    }
}

fn run_host_cmd(
    program: &Path,
    args: &[&str],
    cwd: &Path,
) -> std::io::Result<std::process::Output> {
    let seconds = if args == PLUGIN_LIST { 5 } else { 120 };
    semctx_git_observation::command_output(
        host_command(program).args(args).current_dir(cwd),
        std::time::Duration::from_secs(seconds),
        2 * 1024 * 1024,
    )
}

// A successful host command alone does not say which version the next session will load.
fn installed_version_matches(host: &str, bytes: &[u8]) -> bool {
    let Ok(inventory) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    if crate::plugin_status::metadata::unique_json_object_keys(bytes) != Some(true) {
        return false;
    }
    let rows = if host == "codex" {
        &inventory["installed"]
    } else {
        &inventory
    };
    let Some(rows) = rows.as_array() else {
        return false;
    };
    let mut matches = rows.iter().filter(|row| match host {
        "codex" => row["pluginId"] == CODEX_PLUGIN,
        "claude" => row["id"] == CLAUDE_PLUGIN && row["scope"] == "user",
        _ => false,
    });
    let Some(plugin) = matches.next() else {
        return false;
    };
    matches.next().is_none()
        && plugin["enabled"] == true
        && (host != "codex" || plugin["installed"] == true)
        && plugin["version"] == env!("SEMCTX_CLI_VERSION")
}

mod interface;
mod inventory;

// The MCP preflight describes a default, empty project. An upgrade can
// already contain authored files. Inspect every destination before making
// host changes, and use the same validated config and model as setup.
fn preflight_install(top: &Path) -> Result<(), ()> {
    let dir = top.join(".semctx");
    if super::is_linked_or_reparse(&dir) || super::is_linked_or_reparse(&top.join(".gitignore")) {
        return Err(());
    }
    if !crate::setup_native::mcp::check_workspace_entries(top).map_err(|_| ())? {
        return crate::setup_native::mcp::report(top, false, false, || false)
            .map(|_| ())
            .map_err(|_| ());
    }
    for name in ["context-packs", "working", "semantic"] {
        let path = dir.join(name);
        if super::is_linked_or_reparse(&path)
            || (path.try_exists().map_err(|_| ())? && !path.is_dir())
        {
            return Err(());
        }
    }
    for (name, _) in crate::setup_native::templates().ok_or(())? {
        let path = dir.join("semantic").join(name);
        if super::is_linked_or_reparse(&path)
            || (path.try_exists().map_err(|_| ())? && !path.is_file())
        {
            return Err(());
        }
    }
    let ignore = top.join(".gitignore");
    if ignore.try_exists().map_err(|_| ())? {
        crate::setup_native::read_regular(&ignore, 1024 * 1024).map_err(|_| ())?;
    }
    index_repository::load_config_json(top).ok_or(())?;
    let check = crate::semantic_check::general::check(top).map_err(|_| ())?;
    if check["diagnostics"]
        .as_array()
        .ok_or(())?
        .iter()
        .any(|d| d["severity"] == "error")
    {
        return Err(());
    }
    Ok(())
}

fn workspace(root: &Path) -> Result<Option<PathBuf>, ()> {
    let git =
        semctx_git_observation::git_output(root, &["rev-parse", "--show-toplevel"], 16 * 1024)
            .map_err(|_| ())?;
    if !git.status.success() {
        return if git.status.code() == Some(128)
            && git.stderr.starts_with(b"fatal: not a git repository")
        {
            Ok(None)
        } else {
            Err(())
        };
    }
    let top = PathBuf::from(
        std::str::from_utf8(&git.stdout)
            .map_err(|_| ())?
            .trim_end_matches(['\n', '\r']),
    );
    if !git.stderr.is_empty()
        || !top.is_absolute()
        || !crate::readiness::ordinary_path(&top)
        || super::has_linked_or_reparse_ancestor(&top)
    {
        return Err(());
    }
    let top = semctx_index_publication::canonical_repository_path(&top).map_err(|_| ())?;
    if !root.starts_with(&top) {
        return Err(());
    }
    preflight_install(&top)?;
    Ok(Some(top))
}

struct HostPlan {
    name: &'static str,
    program: Option<PathBuf>,
    status: &'static str,
    expected: Option<inventory::Inventory>,
    probes: Vec<Value>,
    reason: Option<&'static str>,
}

impl HostPlan {
    fn new(name: &'static str, selection: &str) -> Self {
        let wanted = matches!(selection, "auto" | "all") || selection == name;
        let program = wanted.then(|| find_on_path(name)).flatten();
        let status = if !wanted {
            "not-requested"
        } else if program.is_some() {
            "planned"
        } else if selection == "auto" {
            "not-detected"
        } else {
            "missing"
        };
        Self {
            name,
            program,
            status,
            expected: None,
            probes: Vec::new(),
            reason: matches!(status, "missing" | "not-detected").then_some("HOST_NOT_DETECTED"),
        }
    }

    fn inspect(&mut self, root: &Path) {
        if self.status != "planned" {
            return;
        }
        match inventory::observe(self.name, root) {
            Err(status) => self.status = status,
            Ok(state)
                if self
                    .expected
                    .as_ref()
                    .is_some_and(|earlier| *earlier != state) =>
            {
                self.status = "failed"
            }
            Ok(state) => self.expected = Some(state),
        }
    }

    fn blocked(&self) -> bool {
        matches!(self.status, "failed" | "conflict" | "missing")
    }

    fn check_interface(&mut self) {
        if let Some(program) = &self.program
            && self.status == "planned"
        {
            self.reason = interface::check(self.name, program, &mut self.probes);
            if self.reason.is_some() {
                self.status = "failed";
            }
        }
    }

    fn apply(&mut self, root: &Path, steps: &mut Vec<Value>) {
        self.inspect(root);
        if self.status != "planned" {
            return;
        }
        let (Some(program), Some(expected)) = (&self.program, &self.expected) else {
            self.status = "failed";
            return;
        };
        let existing = expected.version.is_some();
        let market: &[&str] = match (self.name, expected.source.is_some()) {
            ("codex", false) => &[
                "plugin",
                "marketplace",
                "add",
                "hoklims/semctx",
                "--ref",
                "stable",
                "--json",
            ],
            ("codex", true) => &[
                "plugin",
                "marketplace",
                "upgrade",
                "semctx-stable",
                "--json",
            ],
            (_, false) => &[
                "plugin",
                "marketplace",
                "add",
                "hoklims/semctx@stable",
                "--scope",
                "user",
            ],
            (_, true) => &["plugin", "marketplace", "update", "semctx-stable"],
        };
        let plugin: &[&str] = if self.name == "codex" {
            &["plugin", "add", CODEX_PLUGIN, "--json"]
        } else {
            &[
                "plugin",
                if existing { "update" } else { "install" },
                CLAUDE_PLUGIN,
                "--scope",
                "user",
            ]
        };
        self.status = "failed";
        for command in [market, plugin, PLUGIN_LIST] {
            let mut step = json!({"host":self.name,"status":"failed","command":command});
            // Only report bounded diagnostics. Neither host output stream belongs in the report.
            let error = match run_host_cmd(program, command, root) {
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    Some("host command timed out")
                }
                Err(_) => Some("host command or output capture failed"),
                Ok(output) if !output.status.success() => {
                    step["exitCode"] = json!(output.status.code().unwrap_or(1));
                    Some("host command failed; check the host's plugin interface")
                }
                Ok(_) if command == market => {
                    let verified = inventory::observe(self.name, root).is_ok_and(|state| {
                        state.source.is_some()
                            && (expected.source.is_none() || expected.source == state.source)
                            && state.version == expected.version
                    });
                    (!verified).then_some("could not confirm the stable marketplace source before plugin installation")
                }
                Ok(output) if command == PLUGIN_LIST => {
                    let verified = installed_version_matches(self.name, &output.stdout)
                        && inventory::observe(self.name, root).is_ok_and(|state| {
                            state.source.is_some()
                                && state.version.as_deref() == Some(env!("SEMCTX_CLI_VERSION"))
                        });
                    (!verified)
                        .then_some("could not confirm the installed and enabled Semctx version")
                }
                Ok(_) => None,
            };
            if let Some(detail) = error {
                step["detail"] = json!(detail);
                steps.push(step);
                return;
            }
            step["status"] = json!("ok");
            steps.push(step);
        }
        self.status = if existing { "updated" } else { "installed" };
    }

    fn report(&self, steps: &[Value]) -> Value {
        let mut host = json!({"status":self.status,"version":null,
            "inventoryProbes":self.probes,"reason":self.reason,
            "interfaceUnsupported":self.reason==Some(interface::UNSUPPORTED),
            "restartRequired":matches!(self.status,"installed"|"updated"),
            "steps":steps.iter().filter(|step|step["host"]==self.name).collect::<Vec<_>>(),
        });
        if self.blocked() {
            host["error"] = json!(match self.status {
                _ if self.reason == Some(interface::UNSUPPORTED) =>
                    "host CLI does not support the plugin commands",
                _ if !self.probes.is_empty() && self.reason.is_some() =>
                    "host inventory query failed",
                "missing" => "requested host executable is not on PATH",
                "conflict" =>
                    "resolve the conflicting marketplace, plugin registration or override before retrying",
                _ => "could not confirm the host's declarative plugin state or installation",
            });
        }
        host
    }
}

pub(super) fn run_install(args: &ParsedArgs<'_>) -> Option<i32> {
    let dry_run = args.flag_bool("dry-run");
    let skip_setup = args.flag_bool("skip-setup");
    if dry_run || skip_setup {
        return None;
    }
    if cfg!(windows)
        && let Ok(pathext) = std::env::var("PATHEXT")
        && pathext
            .split(';')
            .any(|seg| seg.contains("..") || seg.contains('/') || seg.contains('\\'))
    {
        return None;
    }
    let host_arg = args.flag_string("host").unwrap_or("auto");
    if !matches!(host_arg, "auto" | "claude" | "codex" | "all") {
        return Some(emit_error(
            "INVALID_TASK_INPUT",
            format!("--host must be auto|claude|codex|all, got \"{host_arg}\""),
        ));
    }
    let root = match resolve_root(args) {
        Ok(root) => root,
        Err(error) => return Some(emit_error("INVALID_TASK_INPUT", error)),
    };
    let mut plans = [
        HostPlan::new("claude", host_arg),
        HostPlan::new("codex", host_arg),
    ];
    if plans.iter().all(|plan| plan.program.is_none()) {
        return None;
    }
    let mut steps = Vec::new();
    let planned = workspace(&root);
    let cwd = planned
        .as_ref()
        .ok()
        .and_then(Option::as_deref)
        .unwrap_or(&root);
    let mut failed = planned.is_err();
    if !failed {
        // Reobserve every selected host together at the apply boundary.
        for _ in 0..2 {
            for plan in &mut plans {
                plan.inspect(cwd);
            }
            if plans.iter().any(HostPlan::blocked) {
                failed = true;
                break;
            }
        }
    }
    // Applying starts here. The declarative preflight and all preview/refusal
    // paths above must remain free of host commands.
    let mut workspace_changed = false;
    if !failed {
        for plan in &mut plans {
            plan.check_interface();
        }
        workspace_changed = workspace(&root) != planned;
        for plan in &mut plans {
            plan.inspect(cwd);
        }
        failed = workspace_changed || plans.iter().any(HostPlan::blocked);
    }
    if !failed {
        for plan in &mut plans {
            plan.apply(cwd, &mut steps);
            if plan.blocked() {
                failed = true;
                break;
            }
        }
    }
    let setup_status = match &planned {
        _ if workspace_changed => "failed",
        Err(()) => "failed",
        _ if failed => "skipped",
        Ok(None) => "not-a-repository",
        Ok(Some(top))
            if workspace(&root) == planned
                && crate::setup_native::mcp::report(top, true, false, || true)
                    .is_ok_and(|report| report["setupReady"] == true) =>
        {
            "ok"
        }
        Ok(Some(_)) => "failed",
    };
    failed |= setup_status == "failed";
    let mut next = match setup_status {
        "not-a-repository" => vec!["open a Git repository and run 'semctx setup'"],
        "failed" => vec!["check Git and run 'semctx setup --dry-run' at the repository root"],
        "skipped" => vec!["check the requested hosts and their plugin settings before retrying"],
        _ => vec!["restart the host to load the installed plugin"],
    };
    for plan in &plans {
        if plan.reason == Some(interface::UNSUPPORTED) {
            next.insert(0, if plan.name=="codex" {
                "Codex does not support the plugin commands. Update the Codex CLI before retrying"
            } else {
                "Claude Code does not support the plugin commands. Update Claude Code before retrying"
            });
        }
    }
    let workspace = json!({"status":setup_status,"root":planned.ok().flatten()});
    let report = json!({
        "schemaVersion":1,"host":host_arg,"selection":host_arg,"dryRun":false,
        "ok":!failed,"version":env!("SEMCTX_CLI_VERSION"),
        "hosts":{"claude":plans[0].report(&steps),"codex":plans[1].report(&steps)},
        "setup":workspace,"workspace":workspace,"steps":steps,"next":next,
    });
    if args.flag_bool("json") {
        let _ = print_json(&report);
    } else {
        println!(
            "semctx install (host={host_arg}): claude={}, codex={}, setup={setup_status}",
            plans[0].status, plans[1].status
        );
        println!("{}", next[0]);
    }
    Some(i32::from(failed))
}
