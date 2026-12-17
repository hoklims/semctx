use crate::readiness;
use semctx_cli_args::parse_args;
use std::ffi::OsString;
use std::io::{self, IsTerminal};

#[cfg(all(any(unix, windows), feature = "mcp-verify-authorization-proof"))]
mod verify_authorization;

const HELP: &str = include_str!(concat!(env!("OUT_DIR"), "/cli-help.txt"));
const VERSION: &str = env!("SEMCTX_CLI_VERSION");

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&tokens);
    let command = parsed.positionals().first().copied();
    if command == Some("version") || (command.is_none() && parsed.flag_bool("version")) {
        println!("{VERSION}");
        return Some(0);
    }

    let Some(command) = command else {
        println!("{HELP}");
        return Some(i32::from(!parsed.flag_bool("help")));
    };
    if matches!(
        parsed.positionals(),
        ["control", "verify-authorization", ..]
    ) {
        let usage = "semctx control verify-authorization <request.json>";
        let unsupported: Vec<_> = parsed
            .flags()
            .iter()
            .filter(|(flag, _)| !matches!(*flag, "json" | "root"))
            .map(|(flag, _)| format!("--{flag}"))
            .collect();
        if !unsupported.is_empty() {
            return fail(&format!(
                "Error: unsupported option(s) for {usage}: {}",
                unsupported.join(", ")
            ));
        }
        if !matches!(parsed.positionals(), [_, _, request] if !request.is_empty()) {
            return fail(&format!("Error: usage: {usage}"));
        }
        #[cfg(all(any(unix, windows), feature = "mcp-verify-authorization-proof"))]
        return match verify_authorization::run(&parsed, parsed.positionals()[2]) {
            Ok(code) => Some(code),
            Err(error) => fail(&format!("Error: {error}")),
        };
        #[cfg(not(all(any(unix, windows), feature = "mcp-verify-authorization-proof")))]
        return None;
    }
    if command == "help" || parsed.flag_bool("help") {
        println!("{HELP}");
        return Some(0);
    }
    if let ["verify", rest @ ..] = parsed.positionals() {
        match rest {
            ["diff", ..] | ["hook", "pre-commit" | "pre-push", ..] => (),
            ["hook", operands @ ..] => {
                let hook = operands.first().copied();
                let details = serde_json::json!({"hook": hook});
                eprintln!(
                    "{} [INVALID_TASK_INPUT] verify hook expects pre-commit or pre-push, got \"{}\"",
                    paint("ERROR", 31),
                    hook.unwrap_or("(none)")
                );
                println!("{}", paint(&format!("{details:#}"), 2));
                return Some(1);
            }
            _ => {
                let subcommand = rest.first().copied().unwrap_or("(none)");
                eprintln!(
                    "{} unknown 'verify' subcommand: {subcommand} (expected: diff, hook)",
                    paint("ERROR", 31)
                );
                return Some(2);
            }
        }
    }
    for (group, expected) in [
        ("task", "create"),
        ("context", "prepare"),
        ("impact", "diff"),
    ] {
        if let [head, rest @ ..] = parsed.positionals()
            && *head == group
            && rest.first().copied() != Some(expected)
        {
            let subcommand = rest.first().copied().unwrap_or("(none)");
            eprintln!(
                "{} unknown '{group}' subcommand: {subcommand} (expected: {expected})",
                paint("ERROR", 31)
            );
            return Some(2);
        }
    }
    if let Some(path) = readiness::malformed_workspace(args) {
        let details = serde_json::json!({"path": path, "expected": "directory"});
        eprintln!(
            "{} [CONFIG_INVALID] workspace entry must be a directory",
            paint("ERROR", 31)
        );
        println!("{}", paint(&format!("{details:#}"), 2));
        return Some(1);
    }
    match command {
        "install" | "plugin-status" | "setup" | "init" | "index" | "index-health" | "task"
        | "context" | "inspect" | "bench" | "verify" | "impact" | "semantic" | "change"
        | "control" | "status" | "doctor" | "support" | "feedback" | "migrate" => None,
        _ => {
            eprintln!("{} unknown command: {command}", paint("ERROR", 31));
            println!("{HELP}");
            Some(2)
        }
    }
}

fn fail(message: &str) -> Option<i32> {
    eprintln!("{} {message}", paint("ERROR", 31));
    Some(1)
}

fn paint(text: &str, code: u8) -> String {
    if io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}
