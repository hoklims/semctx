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
    assert!(excludes.contains(&json!("**/target/**")));
    assert!(!excludes.contains(&json!("target")));
}

#[test]
fn init_polyglot_refuses_malformed_and_escaping_cargo_manifests_and_detects_single_crate() {
    let malformed = tempfile::tempdir().unwrap();
    fs::write(malformed.path().join("Cargo.toml"), "[package\nname =").unwrap();
    let bad = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["init", "--polyglot", "--dry-run", "--json", "--root"])
        .arg(malformed.path())
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1), "{bad:?}");
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("CONFIG_INVALID")
            && String::from_utf8_lossy(&bad.stderr).contains("malformed Cargo.toml"),
        "{bad:?}"
    );
    assert!(!malformed.path().join(".semctx").exists());

    let escaping = tempfile::tempdir().unwrap();
    fs::write(
        escaping.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"../outside\"]\n",
    )
    .unwrap();
    let esc = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["init", "--polyglot", "--json", "--root"])
        .arg(escaping.path())
        .output()
        .unwrap();
    assert_eq!(esc.status.code(), Some(1), "{esc:?}");
    assert!(
        String::from_utf8_lossy(&esc.stderr).contains("CONFIG_INVALID")
            && String::from_utf8_lossy(&esc.stderr).contains("../outside"),
        "{esc:?}"
    );
    assert!(!escaping.path().join(".semctx").exists());

    let single = tempfile::tempdir().unwrap();
    fs::create_dir_all(single.path().join("src")).unwrap();
    fs::write(
        single.path().join("Cargo.toml"),
        "[package]\nname = \"solo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let solo = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["init", "--polyglot", "--dry-run", "--json", "--root"])
        .arg(single.path())
        .output()
        .unwrap();
    assert_eq!(solo.status.code(), Some(0), "{solo:?}");
    let payload: Value = serde_json::from_slice(&solo.stdout).unwrap();
    let includes = payload["config"]["include"].as_array().unwrap();
    let excludes = payload["config"]["exclude"].as_array().unwrap();
    assert!(includes.contains(&json!("src/**/*.rs")));
    assert!(!includes.contains(&json!("crates/**/*.rs")));
    assert!(excludes.contains(&json!("**/target/**")));
    assert!(!excludes.contains(&json!("target")));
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

#[cfg(feature = "native-only")]
fn native_bin_dir() -> &'static Path {
    static PAYLOAD: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    PAYLOAD
        .get_or_init(|| {
            let dir = tempfile::tempdir().expect("create temporary native bin directory");
            let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .expect("resolve repository root");
            let built = Command::new("bun")
                .current_dir(&repo_root)
                .arg(repo_root.join("scripts/build-typescript-indexer.ts"))
                .arg(dir.path())
                .output()
                .expect("run build-typescript-indexer.ts");
            assert!(
                built.status.success(),
                "build-typescript-indexer.ts failed: {}",
                String::from_utf8_lossy(&built.stderr)
            );
            let target = dir
                .path()
                .join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
            fs::copy(env!("CARGO_BIN_EXE_semctx"), &target).expect("copy semctx binary");
            dir
        })
        .path()
}

#[cfg(feature = "native-only")]
#[test]
fn setup_polyglot_dry_run_and_apply_agree_on_mixed_cargo_only_ts_python_monorepo() {
    let bin_dir = native_bin_dir();
    let semctx_bin = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_repo(root);
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::create_dir_all(root.join("apps/web/src")).unwrap();
    fs::create_dir_all(root.join("packages/lib/src")).unwrap();
    fs::create_dir_all(root.join("crates/core/src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    fs::write(
        root.join("crates/core/Cargo.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        root.join("apps/web/src/api.ts"),
        "export const apiVersion = 1;\n",
    )
    .unwrap();
    fs::write(
        root.join("packages/lib/src/user.ts"),
        "export interface User { id: string }\n",
    )
    .unwrap();
    fs::write(
        root.join("packages/lib/src/feature.py"),
        "def compute_score(value: int) -> int:\n    return value + 1\n",
    )
    .unwrap();
    fs::write(
        root.join("crates/core/src/lib.rs"),
        "pub fn core_ready() -> bool {\n    true\n}\n",
    )
    .unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "mixed cargo ts python monorepo"]);

    let dry = Command::new(&semctx_bin)
        .args(["setup", "--polyglot", "--dry-run", "--json", "--root"])
        .arg(root)
        .output()
        .unwrap();
    assert_eq!(dry.status.code(), Some(0), "{dry:?}");
    assert!(dry.stderr.is_empty(), "{dry:?}");
    let dry_report: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(dry_report["kind"], "setup_plan");
    assert_eq!(dry_report["selection"]["selectedFiles"], 4);
    assert_eq!(
        dry_report["selection"]["selectedByLanguage"],
        json!({
            "typescript": 2,
            "javascript": 0,
            "python": 1,
            "markdown": 0,
            "sql": 0,
            "rust": 1
        })
    );
    assert_eq!(
        dry_report["scope"]["sourceFamilies"],
        json!(["typescript", "python", "rust"])
    );
    assert_eq!(
        dry_report["scope"]["counts"],
        json!({"observed": 4, "selected": 4, "excluded": 0, "unavailable": 0})
    );
    assert!(!root.join(".semctx").exists());

    let applied = Command::new(&semctx_bin)
        .args(["setup", "--polyglot", "--json", "--root"])
        .arg(root)
        .output()
        .unwrap();
    assert_eq!(applied.status.code(), Some(0), "{applied:?}");
    assert!(applied.stderr.is_empty(), "{applied:?}");
    let apply_report: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(apply_report["kind"], "setup");
    assert_eq!(apply_report["polyglot"], true);
    assert_eq!(
        apply_report["selectedFiles"],
        dry_report["selection"]["selectedFiles"]
    );
    assert_eq!(
        apply_report["selection"]["selectedByLanguage"],
        dry_report["selection"]["selectedByLanguage"]
    );
    assert_eq!(apply_report["scope"], dry_report["scope"]);

    let written_config: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".semctx/config.json")).unwrap())
            .unwrap();
    assert_eq!(written_config["version"], 2);
    assert_eq!(written_config["languages"]["rust"], "on");
    let includes = written_config["include"].as_array().unwrap();
    assert!(includes.contains(&json!("apps/*/src/**/*.{ts,tsx,mts,cts,py}")));
    assert!(includes.contains(&json!("packages/*/src/**/*.{ts,tsx,mts,cts,py}")));
    assert!(includes.contains(&json!("crates/*/**/*.rs")));
}

#[cfg(feature = "native-only")]
#[test]
fn setup_polyglot_dry_run_declines_character_class_globs_fail_closed() {
    let bin_dir = native_bin_dir();
    let semctx_bin = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    for (exclude_pattern, expected_apply_rust) in
        [("crates/[!-z]*", 2u64), ("crates/*[!a]*src", 4u64)]
    {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        init_git_repo(root);
        fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
        fs::create_dir_all(root.join("apps/web/src")).unwrap();
        fs::create_dir_all(root.join("crates/alpha/src")).unwrap();
        fs::create_dir_all(root.join("crates/core/src")).unwrap();
        fs::create_dir_all(root.join("crates/-keep/src")).unwrap();
        fs::create_dir_all(root.join("crates/z-keep/src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            format!("[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"{exclude_pattern}\"]\n"),
        )
        .unwrap();
        for (dir, pkg) in [
            ("crates/alpha", "alpha"),
            ("crates/core", "core"),
            ("crates/-keep", "dash_keep"),
            ("crates/z-keep", "z_keep"),
        ] {
            fs::write(
                root.join(dir).join("Cargo.toml"),
                format!("[package]\nname = \"{pkg}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            )
            .unwrap();
            fs::write(
                root.join(dir).join("src/lib.rs"),
                "pub fn ready() -> bool { true }\n",
            )
            .unwrap();
        }
        fs::write(
            root.join("apps/web/src/api.ts"),
            "export const apiVersion = 1;\n",
        )
        .unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "character class exclusion"]);

        let dry = Command::new(&semctx_bin)
            .args(["setup", "--polyglot", "--dry-run", "--json", "--root"])
            .arg(root)
            .output()
            .unwrap();
        assert_eq!(
            dry.status.code(),
            Some(1),
            "dry-run must decline unsupported glob {exclude_pattern:?} fail-closed with setup_conflict: {dry:?}"
        );
        let dry_report: Value = serde_json::from_slice(&dry.stdout).unwrap();
        assert_eq!(dry_report["kind"], "setup_conflict");
        assert_eq!(dry_report["verdict"], "SETUP_REFUSED");
        assert_eq!(dry_report["setupReady"], false);
        assert_eq!(dry_report["conflict"]["code"], "CONFIG_INVALID");
        assert_eq!(
            dry_report["conflict"]["message"],
            "unsupported workspace glob pattern in setup dry-run"
        );
        assert_eq!(
            dry_report["conflict"]["details"]["pattern"],
            format!("{exclude_pattern}/**")
        );
        assert!(!root.join(".semctx").exists());

        // Non-dry-run `setup --polyglot` apply uses the real extractor and must still succeed.
        let applied = Command::new(&semctx_bin)
            .args(["setup", "--polyglot", "--json", "--root"])
            .arg(root)
            .output()
            .unwrap();
        assert_eq!(
            applied.status.code(),
            Some(0),
            "apply must still succeed on {exclude_pattern:?}: {applied:?}"
        );
        let apply_report: Value = serde_json::from_slice(&applied.stdout).unwrap();
        assert_eq!(apply_report["kind"], "setup");
        assert_eq!(
            apply_report["selection"]["selectedByLanguage"]["typescript"],
            1
        );
        assert_eq!(
            apply_report["selection"]["selectedByLanguage"]["rust"],
            expected_apply_rust
        );
    }
}
