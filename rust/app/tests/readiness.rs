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
            &include_bytes!("../../app-cases/status-uninitialized.stdout")[..],
        ),
        (
            "index-health",
            &include_bytes!("../../app-cases/index-health-uninitialized.stdout")[..],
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
fn existing_workspace_and_other_flags_keep_using_bun() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join(".semctx"))?;
    fs::write(root.path().join(".semctx/config.json"), b"{}")?;
    let uninitialized = tempfile::tempdir()?;
    for command in ["status", "index-health"] {
        assert_uses_bun(root.path(), &[command, "--json"])?;
        assert_uses_bun(uninitialized.path(), &[command, "--json", "--version"])?;
        assert_uses_bun(
            uninitialized.path(),
            &[command, "--json", "--root", "missing"],
        )?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn dangling_workspace_link_keeps_using_bun() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    std::os::unix::fs::symlink(root.path().join("missing"), root.path().join(".semctx"))?;
    for command in ["status", "index-health"] {
        assert_uses_bun(root.path(), &[command, "--json"])?;
    }
    Ok(())
}

fn assert_uses_bun(root: &std::path::Path, args: &[&str]) -> io::Result<()> {
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(args)
        .current_dir(root)
        .env("PATH", root)
        .output()?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("semctx: cannot run Bun: "));
    Ok(())
}
