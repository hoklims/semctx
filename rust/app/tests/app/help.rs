use std::io;
use std::process::Command;

#[test]
fn standalone_help_prints_usage_without_bun() -> io::Result<()> {
    let empty = tempfile::tempdir()?;
    for (arguments, code) in [
        (&[][..], 1),
        (&["help"][..], 0),
        (&["--help"][..], 0),
        (&["--help=true"][..], 0),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(arguments)
            .current_dir(empty.path())
            .env("PATH", empty.path())
            .output()?;
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert_eq!(
            output.stdout,
            include_bytes!("../../../app-cases/help.stdout")
        );
        assert!(output.stderr.is_empty());
    }
    Ok(())
}
