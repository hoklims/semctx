use std::fs;
use std::io;
use std::process::Command;

#[test]
fn absent_semctx_directory_reports_unavailable_without_bun_or_writes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let caller = tempfile::tempdir()?;
    fs::create_dir(caller.path().join(".semctx"))?;
    for (command, expected) in [
        (
            "status",
            &include_bytes!("../../../app-cases/status-uninitialized.stdout")[..],
        ),
        (
            "index-health",
            &include_bytes!("../../../app-cases/index-health-uninitialized.stdout")[..],
        ),
    ] {
        for root_flag in [false, true] {
            let mut launcher = Command::new(env!("CARGO_BIN_EXE_semctx"));
            launcher
                .args([command, "--json"])
                .current_dir(root.path())
                .env("PATH", root.path());
            if root_flag {
                launcher
                    .current_dir(caller.path())
                    .arg("--root")
                    .arg(root.path());
            }
            let output = launcher.output()?;
            assert_eq!(output.status.code(), Some(3), "{output:?}");
            assert_eq!(output.stdout, expected);
            assert!(output.stderr.is_empty());
            assert!(fs::read_dir(root.path())?.next().is_none());
        }
    }
    Ok(())
}

#[test]
fn indexed_workspace_and_other_flags_refuse_unsupported_scope() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join(".semctx"))?;
    fs::write(root.path().join(".semctx/config.json"), b"{}")?;
    fs::write(root.path().join(".semctx/semctx.db"), b"invalid")?;
    let uninitialized = tempfile::tempdir()?;
    for command in ["status", "index-health"] {
        assert_native_refusal(root.path(), &[command, "--json"])?;
        assert_native_refusal(
            uninitialized.path(),
            &[command, "--json", "--future-option"],
        )?;
        assert_native_refusal(
            uninitialized.path(),
            &[command, "--json", "--root", "missing"],
        )?;
    }
    Ok(())
}

#[test]
fn configured_without_index_reports_unavailable_without_bun() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join(".semctx");
    fs::create_dir(&workspace)?;
    fs::create_dir(workspace.join("context-packs"))?;
    fs::write(workspace.join("config.json"), b"unparsed configuration")?;
    fs::write(
        workspace.join("verification-state.json"),
        b"unparsed verification state",
    )?;
    for (command, expected) in [
        (
            "status",
            &include_bytes!("../../../app-cases/status-configured-but-unindexed.stdout")[..],
        ),
        (
            "index-health",
            &include_bytes!("../../../app-cases/index-health-configured-but-unindexed.stdout")[..],
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args([command, "--json"])
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        assert_eq!(output.stdout, expected);
        assert!(output.stderr.is_empty());
        assert!(!workspace.join("semctx.db").exists());
    }
    Ok(())
}

#[test]
fn malformed_workspace_members_refuse_unsupported_scope() -> io::Result<()> {
    for malformed in [
        "config.json",
        "context-packs",
        "verification-state.json",
        "semctx.db",
    ] {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join(".semctx");
        fs::create_dir(&workspace)?;
        if malformed != "config.json" {
            fs::write(workspace.join("config.json"), b"{}")?;
        }
        if malformed == "context-packs" {
            fs::write(workspace.join(malformed), b"invalid")?;
        } else {
            fs::create_dir(workspace.join(malformed))?;
        }
        for command in ["status", "index-health"] {
            assert_native_refusal(root.path(), &[command, "--json"])?;
        }
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn dangling_workspace_link_refuses_unsupported_scope() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    std::os::unix::fs::symlink(root.path().join("missing"), root.path().join(".semctx"))?;
    for command in ["status", "index-health"] {
        assert_native_refusal(root.path(), &[command, "--json"])?;
    }
    Ok(())
}

fn assert_native_refusal(root: &std::path::Path, args: &[&str]) -> io::Result<()> {
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(args)
        .current_dir(root)
        .env("PATH", root)
        .output()?;
    assert!(output.stdout.is_empty());
    if matches!(args[0], "status" | "index-health") && !args.contains(&"--future-option") {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let error = if args.contains(&"--root") {
            "[STORE_ERROR]"
        } else {
            "[CONFIG_INVALID]"
        };
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(error),
            "{output:?}"
        );
    } else {
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("outside native preview scope"));
    }
    Ok(())
}
