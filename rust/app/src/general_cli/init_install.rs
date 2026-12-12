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
          head: ${{ github.event.pull_request.head.sha }}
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
    let preset = args.flag_string("preset");
    let preset_github_claude = preset == Some("github-claude");
    let with_gha = args.flag_bool("with-github-action") || preset_github_claude;
    let with_claude = args.flag_bool("with-claude-code") || preset_github_claude;
    let with_devcontainer = args.flag_bool("with-devcontainer");
    if !allow_plain
        && !dry_run
        && !force
        && !polyglot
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

    let config = if polyglot || preset == Some("polyglot") {
        json!({
            "version": 2,
            "selectionMode": "globs-v1",
            "include": ["src/**/*.ts", "src/**/*.tsx", "src/**/*.js", "src/**/*.jsx", "src/**/*.py", "src/**/*.rs", "crates/**/*.rs"],
            "exclude": ["node_modules", "dist", "target", ".git", ".semctx", "coverage"],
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
            "include": ["src/**/*.ts"],
            "exclude": ["node_modules", "dist", ".semctx", ".git", "coverage"],
            "docsDirs": ["docs"],
            "migrationsDirs": ["migrations"],
            "testGlobs": ["**/*.test.ts", "**/*.spec.ts", "test/**/*.ts"],
            "semanticProvider": "none",
            "blockingRules": blocking_rules
        })
    };

    let mut planned: Vec<String> = vec![".semctx/config.json".to_owned(), ".gitignore".to_owned()];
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
    let gitignore_path = root.join(".gitignore");
    let existing_gi = fs::read_to_string(&gitignore_path).unwrap_or_default();
    let (next_gi, changed) = crate::init::gitignore::compute_gitignore(&existing_gi);
    if (changed || !gitignore_path.exists())
        && let Err(error) = write_atomic_regular(&gitignore_path, next_gi.as_bytes())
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

fn run_host_cmd(
    program: &Path,
    args: &[&str],
    cwd: &Path,
) -> Result<(i32, String, String), String> {
    let output = if cfg!(windows)
        && program
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
    {
        let mut cmd = Command::new("cmd.exe");
        cmd.arg("/c").arg(program).args(args).current_dir(cwd);
        cmd.output()
    } else {
        Command::new(program).args(args).current_dir(cwd).output()
    }
    .map_err(|e| e.to_string())?;
    Ok((
        output.status.code().unwrap_or(1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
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
    let want_claude = matches!(host_arg, "auto" | "claude" | "all");
    let want_codex = matches!(host_arg, "auto" | "codex" | "all");

    let claude_bin = want_claude.then(|| find_on_path("claude")).flatten();
    let codex_bin = want_codex.then(|| find_on_path("codex")).flatten();
    if claude_bin.is_none() && codex_bin.is_none() {
        return None;
    }

    let mut steps: Vec<Value> = Vec::new();
    let mut claude_status = if !want_claude {
        "not-requested"
    } else if claude_bin.is_none() {
        if host_arg == "auto" {
            "not-detected"
        } else {
            "missing"
        }
    } else if dry_run {
        "planned"
    } else {
        "installed"
    };
    let mut codex_status = if !want_codex {
        "not-requested"
    } else if codex_bin.is_none() {
        if host_arg == "auto" {
            "not-detected"
        } else {
            "missing"
        }
    } else if dry_run {
        "planned"
    } else {
        "installed"
    };

    if let Some(ref claude) = claude_bin {
        let cmds = [
            vec!["plugin", "marketplace", "add", "hoklims/semctx@stable"],
            vec!["plugin", "install", "semctx@semctx-stable"],
        ];
        if dry_run {
            for c in &cmds {
                steps.push(json!({ "host": "claude", "status": "planned", "command": c }));
            }
        } else {
            for c in &cmds {
                match run_host_cmd(claude, c, &root) {
                    Ok((0, _, _)) => {
                        steps.push(json!({ "host": "claude", "status": "ok", "command": c }));
                    }
                    Ok((code, _, err)) => {
                        claude_status = "failed";
                        steps.push(json!({
                            "host": "claude",
                            "status": "failed",
                            "exitCode": code,
                            "command": c,
                            "detail": err.trim(),
                        }));
                        break;
                    }
                    Err(err) => {
                        claude_status = "failed";
                        steps.push(json!({
                            "host": "claude",
                            "status": "failed",
                            "command": c,
                            "detail": err,
                        }));
                        break;
                    }
                }
            }
        }
    }

    if let Some(ref codex) = codex_bin {
        let cmds = [
            vec!["plugins", "marketplace", "add", "hoklims/semctx"],
            vec!["plugins", "install", "semctx-control@semctx-stable"],
        ];
        if dry_run {
            for c in &cmds {
                steps.push(json!({ "host": "codex", "status": "planned", "command": c }));
            }
        } else {
            for c in &cmds {
                match run_host_cmd(codex, c, &root) {
                    Ok((0, _, _)) => {
                        steps.push(json!({ "host": "codex", "status": "ok", "command": c }));
                    }
                    Ok((code, _, err)) => {
                        codex_status = "failed";
                        steps.push(json!({
                            "host": "codex",
                            "status": "failed",
                            "exitCode": code,
                            "command": c,
                            "detail": err.trim(),
                        }));
                        break;
                    }
                    Err(err) => {
                        codex_status = "failed";
                        steps.push(json!({
                            "host": "codex",
                            "status": "failed",
                            "command": c,
                            "detail": err,
                        }));
                        break;
                    }
                }
            }
        }
    }

    let mut setup_status = "skipped";
    if !skip_setup && !dry_run {
        if let Some(0) = run_setup_inner(args, true, true) {
            setup_status = "ok";
        } else {
            setup_status = "failed";
        }
    } else if !skip_setup && dry_run {
        setup_status = "planned";
    }

    let failed = claude_status == "failed"
        || codex_status == "failed"
        || claude_status == "missing"
        || codex_status == "missing"
        || setup_status == "failed";
    let report = json!({
        "schemaVersion": 1,
        "host": host_arg,
        "dryRun": dry_run,
        "hosts": {
            "claude": { "status": claude_status },
            "codex": { "status": codex_status },
        },
        "setup": { "status": setup_status },
        "steps": steps,
    });
    if args.flag_bool("json") {
        let _ = print_json(&report);
        return Some(if failed { 1 } else { 0 });
    }
    println!(
        "semctx install (host={host_arg}): claude={claude_status}, codex={codex_status}, setup={setup_status}"
    );
    Some(if failed { 1 } else { 0 })
}
