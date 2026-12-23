//! Native CLI tests for `semctx control authorize-{transition,step,deletion}`.
#![cfg(any(
    all(
        unix,
        feature = "unix-mcp-transition-authorization-proof",
        feature = "unix-mcp-step-authorization-proof",
        feature = "unix-mcp-deletion-authorization-proof"
    ),
    all(
        windows,
        feature = "windows-mcp-transition-authorization-proof",
        feature = "windows-mcp-step-authorization-proof",
        feature = "windows-mcp-deletion-authorization-proof"
    )
))]

use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

fn authorize(directory: &Path, subcommand: &str, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["control", subcommand])
        .args(args)
        .current_dir(directory)
        .env_remove("SEMCTX_ROOT")
        .env("NO_COLOR", "1")
        .env("PATH", "")
        .output()
}

#[test]
fn authorize_rejects_missing_or_invalid_inputs_without_workspace_writes() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();

    let missing_flag = authorize(root, "authorize-transition", &[])?;
    assert_eq!(missing_flag.status.code(), Some(1), "{missing_flag:?}");
    assert!(missing_flag.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing_flag.stderr).contains("--input is required"));

    let array_file = root.join("array.json");
    fs::write(&array_file, "[]")?;
    let array_out = authorize(root, "authorize-step", &["--input", "array.json"])?;
    assert_eq!(array_out.status.code(), Some(1), "{array_out:?}");
    assert!(String::from_utf8_lossy(&array_out.stderr).contains("JSON object"));

    let broken_file = root.join("broken.json");
    fs::write(&broken_file, "{")?;
    let broken_out = authorize(root, "authorize-deletion", &["--input", "broken.json"])?;
    assert_eq!(broken_out.status.code(), Some(1), "{broken_out:?}");
    assert!(String::from_utf8_lossy(&broken_out.stderr).contains("not valid JSON"));

    let dir_out = authorize(root, "authorize-transition", &["--input", "."])?;
    assert_eq!(dir_out.status.code(), Some(1), "{dir_out:?}");
    assert!(String::from_utf8_lossy(&dir_out.stderr).contains("regular file"));

    assert!(!root.join(".semctx").exists());
    Ok(())
}

#[test]
fn authorize_transition_defaults_null_and_missing_attestation_requests() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();

    let base_query = json!({
        "fromState": "OBSERVED",
        "toState": "MODELED",
        "risk": "R0",
        "subject": "change.demo",
        "planningCommit": "0123456789abcdef0123456789abcdef01234567",
        "evaluatedAt": "2026-01-01T00:00:00.000Z",
        "proofObligations": ["baseline_captured"],
        "changesL4Invariant": false
    });
    let omitted = root.join("omitted.json");
    fs::write(&omitted, base_query.to_string())?;

    let mut null_query = base_query.clone();
    null_query["attestationRequests"] = Value::Null;
    let null_file = root.join("null-requests.json");
    fs::write(&null_file, null_query.to_string())?;

    let mut with_attestations = base_query.clone();
    with_attestations["attestations"] = json!([]);
    let att_file = root.join("with-attestations.json");
    fs::write(&att_file, with_attestations.to_string())?;

    for name in [
        "omitted.json",
        "null-requests.json",
        "with-attestations.json",
    ] {
        let json_out = authorize(root, "authorize-transition", &["--input", name, "--json"])?;
        assert_eq!(
            json_out.status.code(),
            Some(0),
            "{name} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&json_out.stdout),
            String::from_utf8_lossy(&json_out.stderr)
        );
        assert!(json_out.stderr.is_empty());
        let report: Value = serde_json::from_slice(&json_out.stdout)
            .unwrap_or_else(|e| panic!("expected canonical JSON for {name}: {e}"));
        assert_eq!(report["kind"], "authorize_transition");
        assert!(
            matches!(
                report["terminalStatus"].as_str(),
                Some("success" | "refused")
            ),
            "unexpected report for {name}: {report}"
        );

        let text_out = authorize(root, "authorize-transition", &["--input", name])?;
        assert_eq!(text_out.status.code(), Some(0), "{name} text: {text_out:?}");
        let line = String::from_utf8_lossy(&text_out.stdout);
        assert!(
            line.trim()
                .starts_with(report["terminalStatus"].as_str().unwrap()),
            "unexpected text summary for {name}: {line}"
        );
    }

    assert!(!root.join(".semctx").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn authorize_refuses_symlink_query_input() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let target = root.join("target.json");
    fs::write(&target, "{}")?;
    let link = root.join("link.json");
    std::os::unix::fs::symlink(&target, &link)?;

    let out = authorize(root, "authorize-transition", &["--input", "link.json"])?;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("regular file"));
    Ok(())
}
