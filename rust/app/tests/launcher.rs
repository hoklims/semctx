use std::fs;
use std::io::{self, Write};
use std::process::{Command, Stdio};

#[test]
fn launcher_preserves_arguments_directory_environment_streams_and_exit_status() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let caller = root.path().join("caller");
    let commands = root.path().join("commands");
    fs::create_dir(&caller)?;
    fs::create_dir(&commands)?;
    fs::write(caller.join("caller-directory"), [])?;
    fs::copy(
        env!("CARGO_BIN_EXE_launcher-bun-fixture"),
        commands.join(format!("bun{}", std::env::consts::EXE_SUFFIX)),
    )?;

    let mut command = if cfg!(feature = "packaged-fallback") {
        let launcher = commands.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
        fs::copy(env!("CARGO_BIN_EXE_semctx"), &launcher)?;
        let entry = commands.join("semctx.js");
        fs::write(&entry, [])?;
        let mut command = Command::new(launcher);
        command.env("SEMCTX_EXPECT_ENTRYPOINT", entry);
        command
    } else {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
    };
    let mut process = command
        .args(["status", "--root=two words", "snow ☃", ""])
        .current_dir(&caller)
        .env("PATH", &commands)
        .env("SEMCTX_LAUNCHER_TEST", "forwarded-stderr")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    if let Some(mut stdin) = process.stdin.take() {
        stdin.write_all(b"forwarded-stdin\n")?;
    }
    let output = process.wait_with_output()?;
    assert_eq!(output.status.code(), Some(37), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "status\n--root=two words\nsnow ☃\n\nforwarded-stdin\n"
    );
    assert_eq!(output.stderr, b"forwarded-stderr\n");
    Ok(())
}

#[test]
fn launcher_reports_unavailable_bun_on_stderr() -> io::Result<()> {
    let empty = tempfile::tempdir()?;
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .arg("status")
        .current_dir(empty.path())
        .env("PATH", empty.path())
        .output()?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("semctx: cannot run Bun: "));
    Ok(())
}

#[cfg(feature = "packaged-fallback")]
#[test]
fn relocated_package_launches_colocated_bun_and_requires_bundle() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let package = root.path().join("moved package");
    let caller = root.path().join("caller");
    fs::create_dir(&package)?;
    fs::create_dir(&caller)?;
    fs::write(caller.join("caller-directory"), [])?;
    let launcher = package.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_semctx"), &launcher)?;
    fs::copy(
        env!("CARGO_BIN_EXE_launcher-bun-fixture"),
        package.join(format!("bun{}", std::env::consts::EXE_SUFFIX)),
    )?;
    let entry = package.join("semctx.js");
    fs::write(&entry, [])?;

    let run = || {
        Command::new(&launcher)
            .arg("setup")
            .current_dir(&caller)
            .env("PATH", &caller)
            .env("SEMCTX_EXPECT_ENTRYPOINT", &entry)
            .output()
    };
    let output = run()?;
    assert_eq!(output.status.code(), Some(37), "{output:?}");
    assert_eq!(output.stdout, b"setup\n");
    fs::remove_file(&entry)?;
    let output = run()?;
    assert_eq!(output.status.code(), Some(127), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("semctx.js"));
    Ok(())
}
