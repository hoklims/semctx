use std::io;
use std::process::Command;

#[test]
fn generated_action_uses_the_cli_release_tag() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    assert!(
        Command::new("git")
            .current_dir(&root)
            .args(["init", "-q"])
            .status()?
            .success()
    );
    for options in [
        ["--with-github-action", "--force"],
        ["--preset", "github-claude"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .arg("init")
            .args(options)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        let path = root.join(".github/workflows/semctx.yml");
        let workflow = std::fs::read_to_string(&path)?;
        let expected = format!(
            "- uses: hoklims/semctx/packages/github-action@v{}",
            env!("SEMCTX_CLI_VERSION")
        );
        assert!(
            workflow.lines().any(|line| line.trim() == expected),
            "{workflow}"
        );
        assert!(
            workflow
                .lines()
                .any(|line| line.trim() == "head: ${{ github.sha }}"),
            "{workflow}"
        );
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[test]
fn standalone_version_uses_the_recorded_cli_version_without_bun() -> io::Result<()> {
    let empty = tempfile::tempdir()?;
    for argument in ["--version", "version"] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .arg(argument)
            .current_dir(empty.path())
            .env("PATH", empty.path())
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout,
            include_bytes!("../../../app-cases/version.stdout")
        );
        assert!(output.stderr.is_empty());
    }
    Ok(())
}
