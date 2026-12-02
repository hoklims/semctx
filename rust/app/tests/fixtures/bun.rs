use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> io::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let entrypoint = PathBuf::from(args.next().unwrap_or_default());
    let matches_entrypoint = match std::env::var_os("SEMCTX_EXPECT_ENTRYPOINT") {
        Some(expected) => entrypoint.as_os_str() == expected,
        None => entrypoint.ends_with("apps/cli/src/index.ts"),
    };
    if !entrypoint.is_absolute() || !matches_entrypoint || !entrypoint.is_file() {
        return Ok(ExitCode::from(91));
    }
    if !std::env::current_dir()?.join("caller-directory").is_file() {
        return Ok(ExitCode::from(92));
    }
    let mut stdin = String::new();
    io::stdin().read_to_string(&mut stdin)?;
    for arg in args {
        println!("{}", arg.to_string_lossy());
    }
    print!("{stdin}");
    eprintln!(
        "{}",
        std::env::var("SEMCTX_LAUNCHER_TEST").unwrap_or_default()
    );
    Ok(ExitCode::from(37))
}
