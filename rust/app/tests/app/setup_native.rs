use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

fn plan(root: &Path) -> io::Result<(i32, Value)> {
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["setup", "--dry-run", "--json", "--root"])
        .arg(root)
        .current_dir(root)
        .env("PATH", root)
        .output()?;
    assert!(output.stderr.is_empty(), "{output:?}");
    Ok((
        output.status.code().unwrap(),
        serde_json::from_slice(&output.stdout)?,
    ))
}

#[test]
fn fresh_v1_setup_plan_observes_selection_without_writing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    fs::write(root.join(".gitignore"), ".semctx/\n")?;
    fs::write(root.join("src/cart.ts"), "export const total = 1;\n")?;
    fs::write(root.join("src/ignored.py"), "pass\n")?;
    fs::write(root.join("init.sql"), "create table items (id int);\n")?;
    let (exit, report) = plan(root)?;
    assert_eq!(exit, 0);
    assert_eq!(report["verdict"], "SETUP_PLANNED");
    assert_eq!(report["setupReady"], "unknown");
    assert_eq!(
        report["index"],
        json!({"status":"not-run","reason":"dry-run"})
    );
    assert_eq!(report["selection"]["sourceFiles"], 1);
    assert_eq!(report["selection"]["selectedFiles"], 2);
    assert_eq!(
        report["scope"]["counts"],
        json!({"observed":2,"selected":1,"excluded":1,"unavailable":0})
    );
    assert_eq!(report["semantic"]["gitignore"], "update");
    assert_eq!(report["plannedChanges"].as_array().unwrap().len(), 8);
    assert!(!root.join(".semctx").exists());
    assert_eq!(fs::read_to_string(root.join(".gitignore"))?, ".semctx/\n");
    Ok(())
}

#[test]
fn setup_plan_refuses_malformed_workspace_or_gitignore_without_writing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let malformed = root.join(".semctx");
    fs::write(&malformed, "preserve")?;
    let (exit, report) = plan(root)?;
    assert_eq!(exit, 1);
    assert_eq!(report["kind"], "setup_conflict");
    assert_eq!(
        report["conflict"],
        json!({
            "code":"CONFIG_INVALID", "message":"workspace entry must be a directory",
            "details":{"path":malformed, "expected":"directory"}
        })
    );
    assert_eq!(fs::read_to_string(&malformed)?, "preserve");
    fs::remove_file(&malformed)?;
    fs::create_dir(root.join(".gitignore"))?;
    let (exit, report) = plan(root)?;
    assert_eq!(exit, 1);
    assert_eq!(
        report["conflict"]["message"],
        ".gitignore must be a regular file"
    );
    assert!(root.join(".gitignore").is_dir());
    assert!(!malformed.exists());
    Ok(())
}

#[cfg(feature = "native-only")]
#[test]
fn fresh_sql_setup_publishes_index_and_keeps_verification_unrecorded() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join(".gitignore"), ".semctx/\n")?;
    fs::write(root.join("schema.sql"), "create table items (id int);\n")?;
    for args in [
        vec!["init", "-q"],
        vec!["config", "core.autocrlf", "false"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Setup",
            "-c",
            "user.email=setup@example.test",
            "commit",
            "-qm",
            "base",
        ],
    ] {
        let output = Command::new("git").args(args).current_dir(root).output()?;
        assert!(output.status.success(), "{output:?}");
    }

    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["setup", "--json", "--root"])
        .arg(root)
        .current_dir(root)
        .output()?;
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(report["verdict"], "SETUP_READY");
    assert_eq!(report["indexHealth"]["binding"]["status"], "valid");
    assert_eq!(report["indexHealth"]["freshness"]["verdict"], "DIRTY_KNOWN");
    assert_eq!(report["indexHealth"]["coverage"]["status"], "partial");
    assert_eq!(report["semanticFilesCreated"], 6);
    assert_eq!(
        report["check"],
        json!({"ok":true,"nodes":0,"changes":0,"errors":0})
    );
    assert!(root.join(".semctx/semctx.db").is_file());
    assert!(!root.join(".semctx/verification-state.json").exists());
    let database = root.join(".semctx/semctx.db");
    let before = fs::read(&database)?;
    for (flags, code) in [
        (&["status", "--json"][..], 0),
        (&["status"][..], 0),
        (&["index-health"][..], 2),
        (&["index-health", "--summary", "--json"][..], 2),
    ] {
        let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(flags)
            .current_dir(root)
            .output()?;
        assert_eq!(actual.status.code(), Some(code), "{actual:?}");
        assert!(actual.stderr.is_empty(), "{actual:?}");
        match flags {
            ["status", "--json"] => {
                let status: Value = serde_json::from_slice(&actual.stdout)?;
                assert_eq!(status["schemaVersion"], 1);
                assert_eq!(status["kind"], "control_freshness_status");
                assert_eq!(status["verdict"], "DIRTY_KNOWN");
                assert_eq!(status["reasons"], json!(["WORKING_TREE_DIRTY"]));
                assert_eq!(status["canRunHighRiskControl"], true);
                assert_eq!(status["freshnessSeal"], report["freshnessSeal"]);
            }
            ["status"] => assert_eq!(
                actual.stdout,
                b"DIRTY_KNOWN: WORKING_TREE_DIRTY\n  WORKING_TREE_DIRTY: the seal covers uncommitted changes; it is valid for this exact working tree only (remedy: commit or stash, then semctx index --record)\n"
            ),
            ["index-health"] => assert_eq!(
                actual.stdout,
                b"\nIndex health\n  binding              valid\n  freshness            DIRTY_KNOWN (high-risk capable: yes)\n  coverage             partial (1/1 selected, 0 excluded)\n  outcomes             analyzed 1, disabled 0, unsupported 0, failed 0\n  workspace diagnostics 0\n  top coverage reasons NEGATIVE_COMPLETENESS_MISSING\n  top freshness reasons WORKING_TREE_DIRTY\n"
            ),
            ["index-health", "--summary", "--json"] => {
                let health: Value = serde_json::from_slice(&actual.stdout)?;
                assert_eq!(health["schemaVersion"], 2);
                assert_eq!(health["kind"], "index_health");
                assert_eq!(health["status"], "degraded");
                for field in ["binding", "freshness", "coverage", "reasonSummary"] {
                    assert_eq!(health[field], report["indexHealth"][field]);
                }
                assert_eq!(health["coverage"], json!({
                    "status":"partial", "candidates":1, "selected":1, "excluded":0,
                    "analyzed":1, "disabled":0, "unsupported":0, "failed":0
                }));
                assert_eq!(health["reasonSummary"], json!(["NEGATIVE_COMPLETENESS_MISSING"]));
            }
            _ => unreachable!(),
        }
        assert_eq!(fs::read(&database)?, before);
        assert!(!root.join(".semctx/verification-state.json").exists());
    }
    let refused = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["verify", "diff", "--record", "--json"])
        .current_dir(root)
        .output()?;
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("INVALID_TASK_INPUT"),
        "{refused:?}"
    );
    fs::write(
        root.join(".git/info/attributes"),
        ".gitignore filter=semctx-setup-observation-test\n",
    )?;
    let configured = Command::new("git")
        .args([
            "config",
            "filter.semctx-setup-observation-test.clean",
            "echo observed > .semctx/setup-filter-invoked; cat",
        ])
        .current_dir(root)
        .output()?;
    assert!(configured.status.success(), "{configured:?}");
    let guarded = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["status", "--json"])
        .current_dir(root)
        .output()?;
    assert_eq!(guarded.status.code(), Some(1), "{guarded:?}");
    assert!(guarded.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&guarded.stderr)
            .contains("[GIT_ERROR] unsupported Git conversion attributes"),
        "{guarded:?}"
    );
    assert!(!root.join(".semctx/setup-filter-invoked").exists());
    assert_eq!(fs::read(&database)?, before);
    assert!(!root.join(".semctx/verification-state.json").exists());
    Ok(())
}

#[cfg(feature = "native-only")]
#[test]
fn fresh_typescript_setup_outside_native_admission_leaves_workspace_untouched() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join(".gitignore"), ".semctx/\n")?;
    fs::write(root.join("source.ts"), "export const total = 1;\n")?;
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["setup", "--json"])
        .current_dir(root)
        .env("PATH", root)
        .output()?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("INVALID_TASK_INPUT"),
        "{output:?}"
    );
    assert!(!root.join(".semctx").exists());
    assert_eq!(fs::read_to_string(root.join(".gitignore"))?, ".semctx/\n");
    Ok(())
}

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

fn path_without_bun(bin_dir: &Path) -> std::ffi::OsString {
    let bun_name = format!("bun{}", std::env::consts::EXE_SUFFIX);
    let filtered = std::iter::once(bin_dir.to_path_buf()).chain(
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .filter(|dir| !dir.join(&bun_name).exists()),
    );
    std::env::join_paths(filtered).expect("join sanitized PATH")
}

fn init_git(root: &Path) -> io::Result<()> {
    for args in [
        vec!["init"],
        vec!["config", "user.name", "Semctx Test"],
        vec!["config", "user.email", "semctx@example.com"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let out = Command::new("git").args(args).current_dir(root).output()?;
        assert!(out.status.success(), "{out:?}");
    }
    Ok(())
}

#[cfg(feature = "native-only")]
#[test]
fn general_typescript_setup_succeeds_from_foreign_dir_without_bun_or_node_modules() -> io::Result<()>
{
    let bin_dir = native_bin_dir();
    let semctx_bin = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    fs::write(root.join(".gitignore"), ".semctx/\n")?;
    fs::write(
        root.join("src/cart.ts"),
        "export interface CartItem { price: number }\n",
    )?;
    fs::write(
        root.join("src/total.ts"),
        "import type { CartItem } from './cart';\nexport const sum = (items: CartItem[]): number => items.length;\n",
    )?;
    init_git(root)?;

    let setup = Command::new(&semctx_bin)
        .args(["setup", "--json", "--workers", "2"])
        .current_dir(root)
        .env("PATH", path_without_bun(bin_dir))
        .output()?;
    assert_eq!(setup.status.code(), Some(0), "{setup:?}");
    assert!(setup.stderr.is_empty(), "{setup:?}");
    let report: Value = serde_json::from_slice(&setup.stdout)?;
    assert_eq!(report["kind"], "setup");
    assert_eq!(report["polyglot"], false);
    assert_eq!(report["configWritten"], true);
    assert_eq!(report["selectedFiles"], 2);
    assert_eq!(report["analysisReady"], true);
    assert_eq!(report["verdict"], "SETUP_READY");
    assert!(report["nodes"].as_u64().unwrap_or(0) > 0);
    assert!(root.join(".semctx/semctx.db").is_file());
    let config: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".semctx/config.json"))?)?;
    assert_eq!(config["version"], 1);
    Ok(())
}

#[cfg(feature = "native-only")]
#[test]
fn polyglot_setup_indexes_typescript_and_python_and_refuses_v1_upgrade() -> io::Result<()> {
    let bin_dir = native_bin_dir();
    let semctx_bin = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));

    let poly_temp = tempfile::tempdir()?;
    let poly_root = poly_temp.path();
    fs::create_dir(poly_root.join("src"))?;
    fs::write(poly_root.join(".gitignore"), ".semctx/\n")?;
    fs::write(
        poly_root.join("src/cart.ts"),
        "export interface Order { id: string }\n",
    )?;
    fs::write(
        poly_root.join("src/helper.py"),
        "def compute_total(amount: int) -> int:\n    return amount\n",
    )?;
    init_git(poly_root)?;

    let poly = Command::new(&semctx_bin)
        .args(["setup", "--polyglot", "--json"])
        .current_dir(poly_root)
        .env("PATH", path_without_bun(bin_dir))
        .output()?;
    assert_eq!(poly.status.code(), Some(0), "{poly:?}");
    assert!(poly.stderr.is_empty(), "{poly:?}");
    let poly_report: Value = serde_json::from_slice(&poly.stdout)?;
    assert_eq!(poly_report["kind"], "setup");
    assert_eq!(poly_report["polyglot"], true);
    assert_eq!(poly_report["configWritten"], true);
    assert_eq!(poly_report["selectedFiles"], 2);
    assert_eq!(
        poly_report["selection"]["selectedByLanguage"]["typescript"],
        1
    );
    assert_eq!(poly_report["selection"]["selectedByLanguage"]["python"], 1);
    assert_eq!(poly_report["analysisReady"], true);
    assert_eq!(poly_report["verdict"], "SETUP_READY");
    let poly_config: Value =
        serde_json::from_str(&fs::read_to_string(poly_root.join(".semctx/config.json"))?)?;
    assert_eq!(poly_config["version"], 2);

    let v1_temp = tempfile::tempdir()?;
    let v1_root = v1_temp.path();
    fs::create_dir(v1_root.join("src"))?;
    fs::write(v1_root.join(".gitignore"), ".semctx/\n")?;
    fs::write(v1_root.join("src/cart.ts"), "export const total = 1;\n")?;
    init_git(v1_root)?;
    let init_v1 = Command::new(&semctx_bin)
        .args(["setup", "--json"])
        .current_dir(v1_root)
        .env("PATH", path_without_bun(bin_dir))
        .output()?;
    assert_eq!(init_v1.status.code(), Some(0), "{init_v1:?}");

    let refused = Command::new(&semctx_bin)
        .args(["setup", "--polyglot", "--json"])
        .current_dir(v1_root)
        .env("PATH", path_without_bun(bin_dir))
        .output()?;
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(refused.stderr.is_empty(), "{refused:?}");
    let refused_report: Value = serde_json::from_slice(&refused.stdout)?;
    assert_eq!(refused_report["kind"], "setup_refused");
    assert_eq!(refused_report["reasonCode"], "POLYGLOT_REQUIRES_CONFIG_V2");
    assert_eq!(refused_report["verdict"], "SETUP_REFUSED");
    assert_eq!(refused_report["configVersion"], 1);
    assert_eq!(refused_report["polyglot"], true);
    let kept_config: Value =
        serde_json::from_str(&fs::read_to_string(v1_root.join(".semctx/config.json"))?)?;
    assert_eq!(kept_config["version"], 1);
    Ok(())
}
