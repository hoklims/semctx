mod mcp_read_only;
mod readiness;
mod semantic_check;
mod verify_preflight;

use std::path::Path;
use std::process::{self, Command};

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [flag, operation, root, request] = args.as_slice()
        && flag == "--semctx-mcp-read-only"
    {
        println!(
            "{}",
            mcp_read_only::dispatch(operation, Path::new(root), request)
        );
        return;
    }
    if let [argument] = args.as_slice()
        && (argument == "version" || argument == "--version")
    {
        println!("{}", env!("SEMCTX_CLI_VERSION"));
        return;
    }

    let help_exit = match args.as_slice() {
        [] => Some(1),
        [argument] if argument == "help" || argument == "--help" || argument == "--help=true" => {
            Some(0)
        }
        _ => None,
    };
    if let Some(code) = help_exit {
        println!(
            "{}",
            include_str!(concat!(env!("OUT_DIR"), "/cli-help.txt"))
        );
        process::exit(code);
    }

    if let Some(report) = readiness::unavailable_report(&args) {
        println!("{report}");
        process::exit(3);
    }

    if let Some((report, exit_code)) = semantic_check::simple_check(&args) {
        println!("{report}");
        process::exit(exit_code);
    }

    if let Some(outcome) = verify_preflight::evaluate(&args) {
        process::exit(outcome.write());
    }

    let entrypoint = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/cli/src/index.ts");
    let mut bun = Command::new("bun");
    bun.arg(entrypoint).args(args);

    let error = launch(bun);
    eprintln!("semctx: cannot run Bun: {error}");
    process::exit(127);
}

#[cfg(unix)]
fn launch(mut bun: Command) -> std::io::Error {
    use std::os::unix::process::CommandExt;

    bun.exec()
}

#[cfg(not(unix))]
fn launch(mut bun: Command) -> std::io::Error {
    match bun.status() {
        Ok(status) => process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    }
}
