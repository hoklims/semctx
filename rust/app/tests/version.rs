use std::io;
use std::process::Command;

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
            include_bytes!("../../app-cases/version.stdout")
        );
        assert!(output.stderr.is_empty());
    }
    Ok(())
}
