//! Native CLI tests for `semctx control target-propose`.
#![cfg(any(
    all(
        any(target_os = "linux", target_os = "macos"),
        feature = "unix-mcp-target-propose-proof"
    ),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-target-propose-proof"
    )
))]

use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

fn target_propose(directory: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["control", "target-propose"])
        .args(args)
        .current_dir(directory)
        .env_remove("SEMCTX_ROOT")
        .env("NO_COLOR", "1")
        .env("PATH", "")
        .output()
}

#[test]
fn target_propose_rejects_caller_selected_git_refs_before_reading_input() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();

    for flag in [
        "--base",
        "--head",
        "--base-ref",
        "--head-ref",
        "--baseRef",
        "--headRef",
    ] {
        let out = target_propose(root, &[flag, "main", "--input", "missing.json"])?;
        assert_eq!(out.status.code(), Some(1), "{flag} {out:?}");
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("does not accept caller-selected Git refs") && stderr.contains(flag),
            "{flag}: unexpected stderr: {stderr}"
        );
    }

    assert!(!root.join(".semctx").exists());
    Ok(())
}

#[test]
fn target_propose_rejects_bad_usage_and_invalid_inputs_without_workspace_writes() -> io::Result<()>
{
    let dir = tempfile::tempdir()?;
    let root = dir.path();

    let extra = target_propose(root, &["extra", "--input", "proposal.json"])?;
    assert_eq!(extra.status.code(), Some(1), "{extra:?}");
    assert!(
        String::from_utf8_lossy(&extra.stderr)
            .contains("usage: semctx control target-propose --input <proposal.json>")
    );

    let missing_flag = target_propose(root, &[])?;
    assert_eq!(missing_flag.status.code(), Some(1), "{missing_flag:?}");
    assert!(String::from_utf8_lossy(&missing_flag.stderr).contains("--input is required"));

    let missing_file = target_propose(root, &["--input", "absent.json"])?;
    assert_eq!(missing_file.status.code(), Some(1), "{missing_file:?}");
    assert!(String::from_utf8_lossy(&missing_file.stderr).contains("does not exist"));

    let array_file = root.join("array.json");
    fs::write(&array_file, "[]")?;
    let array_out = target_propose(root, &["--input", "array.json"])?;
    assert_eq!(array_out.status.code(), Some(1), "{array_out:?}");
    assert!(String::from_utf8_lossy(&array_out.stderr).contains("JSON object"));

    let broken_file = root.join("broken.json");
    fs::write(&broken_file, "{")?;
    let broken_out = target_propose(root, &["--input", "broken.json"])?;
    assert_eq!(broken_out.status.code(), Some(1), "{broken_out:?}");
    assert!(String::from_utf8_lossy(&broken_out.stderr).contains("not valid JSON"));

    let dir_out = target_propose(root, &["--input", "."])?;
    assert_eq!(dir_out.status.code(), Some(1), "{dir_out:?}");
    assert!(String::from_utf8_lossy(&dir_out.stderr).contains("regular file"));

    assert!(!root.join(".semctx").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn target_propose_refuses_symlink_input() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let target = root.join("target.json");
    fs::write(&target, "{}")?;
    let link = root.join("link.json");
    std::os::unix::fs::symlink(&target, &link)?;

    let out = target_propose(root, &["--input", "link.json"])?;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("regular file"));
    Ok(())
}
