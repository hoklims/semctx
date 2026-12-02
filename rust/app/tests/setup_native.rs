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
        let expected = Command::new("bun")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/cli/src/index.ts"))
            .args(flags)
            .current_dir(root)
            .output()?;
        let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(flags)
            .current_dir(root)
            .output()?;
        assert_eq!(expected.status.code(), Some(code), "{expected:?}");
        assert_eq!(actual.status.code(), Some(code), "{actual:?}");
        assert_eq!(actual.stdout, expected.stdout);
        assert_eq!(actual.stderr, expected.stderr);
    }
    let refused = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["verify", "diff", "--record", "--json"])
        .current_dir(root)
        .output()?;
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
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
    assert_eq!(guarded.status.code(), Some(2), "{guarded:?}");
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
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!root.join(".semctx").exists());
    assert_eq!(fs::read_to_string(root.join(".gitignore"))?, ".semctx/\n");
    Ok(())
}
