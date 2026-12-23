use serde_json::Value;
use std::io;
use std::process::{Command, Stdio};

#[test]
fn malformed_budget_is_rejected_without_observing_the_workspace() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    for argument in [
        "--budget-ms",
        "--budget-ms=999",
        "--budget-ms=600001",
        "--budget-ms=1000.0",
        "--budget-ms=+1000",
        "--budget-ms=9999999999999999999999999999999",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["status", "--json", argument])
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(2), "{argument}: {output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(
            output.stderr,
            b"ERROR --budget-ms expects an integer from 1000 to 600000\n"
        );
    }
    assert!(std::fs::read_dir(root.path())?.next().is_none());
    Ok(())
}

#[test]
fn supervised_status_preserves_readiness_and_text_rendering() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    for (arguments, expected) in [
        (
            &["status", "--json", "--budget-ms=00000000000000000000000000000000600000"][..],
            &include_bytes!("../../../app-cases/status-uninitialized.stdout")[..],
        ),
        (
            &["status", "--json", "--version", "--budget-ms=600000"][..],
            &include_bytes!("../../../app-cases/status-uninitialized.stdout")[..],
        ),
        (
            &["status", "--budget-ms", "600000"][..],
            &b"UNSEALED: REPOSITORY_NOT_INITIALIZED\n  REPOSITORY_NOT_INITIALIZED: no .semctx/config.json: the repository was never set up (remedy: semctx setup)\n"[..],
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(arguments)
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        assert_eq!(output.stdout, expected);
        assert!(output.stderr.is_empty());
    }
    std::fs::write(root.path().join(".semctx"), b"keep")?;
    let refused = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["status", "--budget-ms=600000", "--json"])
        .current_dir(root.path())
        .env("PATH", root.path())
        .output()?;
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert_eq!(
        refused.stderr,
        b"ERROR [CONFIG_INVALID] workspace entry must be a directory\n"
    );
    let detail: Value = serde_json::from_slice(&refused.stdout)?;
    assert_eq!(detail["expected"], "directory");
    assert_eq!(std::fs::read(root.path().join(".semctx"))?, b"keep");
    Ok(())
}

#[test]
fn private_status_worker_requires_start_acknowledgement() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .arg("--semctx-cli-status-worker")
        .arg(root.path())
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn status_timeout_stops_the_live_git_descendant_without_freshness_evidence() -> io::Result<()> {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let root = tempfile::tempdir()?;
    let workspace = root.path().join(".semctx");
    let binary_directory = root.path().join("bin");
    let marker = root.path().join("git.pid");
    fs::create_dir(&workspace)?;
    fs::create_dir(&binary_directory)?;
    fs::write(workspace.join("config.json"), b"{}")?;
    fs::write(workspace.join("semctx.db"), b"untouched")?;
    let git = binary_directory.join("git");
    fs::write(
        &git,
        b"#!/bin/sh\nprintf '%s\\n' \"$$\" > \"$SEMCTX_STATUS_TEST_PID\"\nexec /bin/sleep 30\n",
    )?;
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755))?;
    let started = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["status", "--budget-ms=2000", "--json"])
        .current_dir(root.path())
        .env("PATH", &binary_directory)
        .env("SEMCTX_STATUS_TEST_PID", &marker)
        .output()?;
    assert!(started.elapsed() < Duration::from_secs(8), "{output:?}");
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(report["verdict"], "TIMEOUT");
    assert_eq!(report["canRunHighRiskControl"], false);
    assert_eq!(
        report["reasons"],
        serde_json::json!(["STATUS_BUDGET_EXCEEDED"])
    );
    assert_eq!(report["freshnessSeal"], Value::Null);
    assert_eq!(report["budget"]["budgetMs"], 2_000);
    assert!(report["budget"]["elapsedMs"].as_u64().unwrap() >= 2_000);
    let pid = fs::read_to_string(marker)?;
    let process = Command::new("/bin/ps")
        .args(["-p", pid.trim(), "-o", "stat="])
        .output()?;
    let state = String::from_utf8_lossy(&process.stdout);
    assert!(
        !process.status.success() || state.trim_start().starts_with('Z'),
        "{state}"
    );
    assert_eq!(fs::read(workspace.join("semctx.db"))?, b"untouched");
    Ok(())
}
