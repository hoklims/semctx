use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join(".git-no-global"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_git_repo(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Fixture Author"),
        ("user.email", "fixture@acme.invalid"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(root, &["config", key, value]);
    }
}

#[test]
fn init_polyglot_detects_monorepo_workspaces_and_preserves_ignore_all_gitignore() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("apps/web/src")).unwrap();
    fs::create_dir_all(root.join("platform/core/src")).unwrap();
    fs::create_dir_all(root.join("crates/engine/src")).unwrap();
    fs::write(
        root.join("package.json"),
        r#"{"name":"acme-monorepo","private":true,"workspaces":["apps/*","platform/*"]}"#,
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    fs::write(root.join("apps/web/src/index.ts"), "export const a = 1;\n").unwrap();
    fs::write(
        root.join("platform/core/src/lib.ts"),
        "export const b = 2;\n",
    )
    .unwrap();
    fs::write(root.join("crates/engine/src/lib.rs"), "pub fn run() {}\n").unwrap();

    let original_gitignore = "node_modules/\n.semctx/\ndist/\n";
    fs::write(root.join(".gitignore"), original_gitignore).unwrap();

    // Dry-run omits .gitignore when an ignore-all .semctx/ rule is already present.
    let dry = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["init", "--polyglot", "--dry-run", "--json", "--root"])
        .arg(root)
        .output()
        .unwrap();
    assert!(dry.status.success(), "{dry:?}");
    let dry_json: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(dry_json["plannedFiles"], json!([".semctx/config.json"]));
    let dry_includes = dry_json["config"]["include"].as_array().unwrap();
    assert!(dry_includes.contains(&json!("apps/*/**/*.ts")));
    assert!(dry_includes.contains(&json!("platform/*/**/*.ts")));
    assert!(dry_includes.contains(&json!("crates/*/**/*.rs")));
    assert!(
        !dry_includes
            .iter()
            .any(|value| value.as_str().is_some_and(|s| s.starts_with("src/")))
    );

    // Real init writes workspace globs and preserves .gitignore byte-for-byte.
    let run = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["init", "--polyglot", "--json", "--root"])
        .arg(root)
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        original_gitignore
    );
    let written_config: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".semctx/config.json")).unwrap())
            .unwrap();
    assert_eq!(written_config["version"], 2);
    assert_eq!(written_config["selectionMode"], "globs-v1");
    assert!(
        written_config["include"]
            .as_array()
            .unwrap()
            .contains(&json!("platform/*/**/*.ts"))
    );

    // Explicit --track-semantic opts into rewriting .gitignore.
    let opt_in = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args([
            "init",
            "--polyglot",
            "--track-semantic",
            "--force",
            "--json",
            "--root",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(opt_in.status.success(), "{opt_in:?}");
    let updated_gitignore = fs::read_to_string(root.join(".gitignore")).unwrap();
    assert!(updated_gitignore.contains("!.semctx/config.json"));
    assert!(updated_gitignore.contains("!.semctx/semantic/**"));
}

#[test]
fn init_polyglot_supports_object_workspaces_unindented_pnpm_yaml_and_exclusions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(
        root.join("package.json"),
        r#"{"name":"acme-monorepo","workspaces":{"packages":["services/*","!services/archived"]}}"#,
    )
    .unwrap();
    // Unindented YAML block sequence under `packages:` followed by another top-level key.
    fs::write(
        root.join("pnpm-workspace.yaml"),
        "packages:\n- 'libs/*'\n- '!libs/deprecated'\ncatalog:\n  typescript: 5.9.3\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"crates/sandbox\"]\n",
    )
    .unwrap();

    let run = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["init", "--polyglot", "--dry-run", "--json", "--root"])
        .arg(root)
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    let payload: Value = serde_json::from_slice(&run.stdout).unwrap();
    let includes = payload["config"]["include"].as_array().unwrap();
    let excludes = payload["config"]["exclude"].as_array().unwrap();
    assert!(includes.contains(&json!("services/*/**/*.ts")));
    assert!(includes.contains(&json!("libs/*/**/*.ts")));
    assert!(includes.contains(&json!("crates/*/**/*.rs")));
    assert!(
        !includes
            .iter()
            .any(|value| value.as_str().is_some_and(|s| s.contains("deprecated")))
    );
    assert!(excludes.contains(&json!("services/archived/**")));
    assert!(excludes.contains(&json!("libs/deprecated/**")));
    assert!(excludes.contains(&json!("crates/sandbox/**")));
}

#[test]
fn index_record_fails_fast_on_untracked_files_in_monorepo() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_repo(root);
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::create_dir_all(root.join("packages/core/src")).unwrap();
    fs::create_dir_all(root.join("packages/excluded/src")).unwrap();
    fs::write(
        root.join("packages/core/src/index.ts"),
        "export const version = 1;\n",
    )
    .unwrap();
    for i in 0..120 {
        fs::write(
            root.join(format!("packages/excluded/src/mod_{i:03}.ts")),
            format!("export const n{i} = {i};\n"),
        )
        .unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "initial acme-monorepo"]);

    fs::create_dir_all(root.join(".semctx")).unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        serde_json::to_string_pretty(&json!({
            "version": 2,
            "selectionMode": "globs-v1",
            "include": ["packages/core/src/**/*.ts"],
            "exclude": ["node_modules", "dist", ".git", ".semctx"],
            "docsDirs": ["docs"],
            "migrationsDirs": ["migrations"],
            "testGlobs": ["**/*.test.ts"],
            "semanticProvider": "none",
            "blockingRules": [],
            "languages": {
                "typescript": "on",
                "javascript": "off",
                "python": "off",
                "rust": "off",
                "sql": "off",
                "markdown": "off"
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Non-ignored untracked file must fail fast before indexing or creating semctx.db.
    fs::write(
        root.join("packages/core/src/untracked.ts"),
        "export const stray = true;\n",
    )
    .unwrap();

    let started = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["index", "--record", "--json", "--root"])
        .arg(root)
        .output()
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("INVALID_TASK_INPUT"), "{stderr}");
    assert!(
        stderr.contains("untracked files are outside the recordable verification scope"),
        "{stderr}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "index --record should fail fast on untracked files, took {elapsed:?}"
    );
    assert!(!root.join(".semctx/semctx.db").exists());
    assert!(!root.join(".semctx/verification-state.json").exists());
}

#[test]
fn status_budget_returns_promptly_on_v2_monorepo_with_many_excluded_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_repo(root);
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::create_dir_all(root.join("packages/core/src")).unwrap();
    fs::create_dir_all(root.join("packages/excluded/src")).unwrap();
    fs::write(
        root.join("packages/core/src/index.ts"),
        "export const version = 1;\n",
    )
    .unwrap();
    for i in 0..200 {
        fs::write(
            root.join(format!("packages/excluded/src/mod_{i:03}.ts")),
            format!("export const n{i} = {i};\n"),
        )
        .unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "initial acme-monorepo"]);

    fs::create_dir_all(root.join(".semctx")).unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        serde_json::to_string_pretty(&json!({
            "version": 2,
            "selectionMode": "globs-v1",
            "include": ["packages/core/src/**/*.ts"],
            "exclude": ["node_modules", "dist", ".git", ".semctx"],
            "docsDirs": ["docs"],
            "migrationsDirs": ["migrations"],
            "testGlobs": ["**/*.test.ts"],
            "semanticProvider": "none",
            "blockingRules": [],
            "languages": {
                "typescript": "on",
                "javascript": "off",
                "python": "off",
                "rust": "off",
                "sql": "off",
                "markdown": "off"
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let started = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["status", "--json", "--budget-ms", "5000", "--root"])
        .arg(root)
        .output()
        .unwrap();
    let elapsed = started.elapsed();

    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_ne!(report["verdict"], "TIMEOUT", "{report:#}");
    assert_eq!(report["verdict"], "UNSEALED");
    assert_eq!(report["reasons"], json!(["REPOSITORY_NOT_INDEXED"]));
    assert!(
        elapsed < Duration::from_secs(3),
        "status --budget-ms 5000 should finish promptly, took {elapsed:?}"
    );
}
