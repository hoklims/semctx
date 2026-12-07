use std::fs;
use std::io;
use std::process::Command;

#[test]
fn relocated_cli_refuses_unsupported_commands_without_a_javascript_runtime() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let package = root.path().join("moved package");
    let caller = root.path().join("caller");
    fs::create_dir(&package)?;
    fs::create_dir(&caller)?;
    let executable = package.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_semctx"), &executable)?;
    let output = Command::new(executable)
        .args(["bench", "--root", "repository with spaces"])
        .current_dir(&caller)
        .env("PATH", &caller)
        .output()?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        b"semctx: command or repository outside native preview scope\n"
    );
    Ok(())
}
