use crate::{cli_prelude, index_read, mcp_dispatch::status_timeout, readiness};
use semctx_cli_args::parse_args;
use serde_json::Value;
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::Command;
use std::time::{Duration, Instant};

const WORKER: &str = "--semctx-cli-status-worker";
const OUTSIDE_NATIVE_SCOPE: i32 = 125;
const MIN_BUDGET_MS: u64 = 1_000;
const MAX_BUDGET_MS: u64 = 600_000;
const OUTPUT_CAP: usize = 1024 * 1024;

pub(crate) fn run(args: &[OsString], started: Instant) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&tokens);
    if args.positionals().first() != Some(&"status")
        || !args.flags().iter().any(|(name, _)| *name == "budget-ms")
    {
        return None;
    }
    let budget = args.flag_string("budget-ms").and_then(parse_budget);
    let Some(budget) = budget else {
        eprintln!(
            "{} --budget-ms expects an integer from {MIN_BUDGET_MS} to {MAX_BUDGET_MS}",
            index_read::paint("ERROR", 31, index_read::color_enabled())
        );
        return Some(2);
    };
    let as_json = args.flag_bool("json");
    let root = match args.flag_string("root") {
        Some(path) => OsString::from(path),
        None => std::env::current_dir().ok()?.into_os_string(),
    };
    let executable = std::env::current_exe().ok()?;
    let mut command = Command::new(executable);
    command.arg(WORKER).arg(root);
    let remaining = Duration::from_millis(budget).saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return timeout(budget, started, as_json);
    }
    let output = match semctx_git_observation::command_output_with_start_ack(
        &mut command,
        remaining,
        OUTPUT_CAP,
    ) {
        Ok(output) => output,
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            return timeout(budget, started, as_json);
        }
        Err(error) => {
            eprintln!("ERROR native status preflight failed: {error}");
            return Some(1);
        }
    };
    if output.status.code() == Some(OUTSIDE_NATIVE_SCOPE)
        && output.stdout.is_empty()
        && output.stderr.is_empty()
    {
        return None;
    }
    let report: Option<Value> = serde_json::from_slice(&output.stdout)
        .ok()
        .filter(|value: &Value| value["kind"] == "control_freshness_status");
    if let Some(report) = report {
        return Some(render(&report, as_json).unwrap_or(1));
    }
    if io::stderr().write_all(&output.stderr).is_err() {
        return Some(1);
    }
    if io::stdout().write_all(&output.stdout).is_err() {
        return Some(1);
    }
    Some(output.status.code().filter(|code| *code != 0).unwrap_or(1))
}

pub(crate) fn worker(args: &[OsString]) -> Option<i32> {
    let [flag, root] = args else {
        return None;
    };
    if flag != WORKER {
        return None;
    }
    if semctx_git_observation::await_start_ack().is_err() {
        return Some(1);
    }
    let args = [
        "status".into(),
        "--json".into(),
        "--root".into(),
        root.clone(),
    ];
    Some(
        semctx_git_observation::within_isolated_process_group(|| {
            if let Some(code) = cli_prelude::run(&args) {
                return code;
            }
            if let Some(report) = readiness::unavailable_report(&args) {
                println!("{report}");
                return 3;
            }
            if let Some((report, _, exit)) = index_read::run(&args) {
                println!("{report}");
                return exit;
            }
            #[cfg(feature = "native-only")]
            {
                OUTSIDE_NATIVE_SCOPE
            }
            #[cfg(not(feature = "native-only"))]
            {
                crate::run_fallback(args.to_vec())
            }
        })
        .unwrap_or(1),
    )
}

fn parse_budget(raw: &str) -> Option<u64> {
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let parsed = raw.trim_start_matches('0').parse::<u64>().ok()?;
    (MIN_BUDGET_MS..=MAX_BUDGET_MS)
        .contains(&parsed)
        .then_some(parsed)
}

fn timeout(budget: u64, started: Instant, as_json: bool) -> Option<i32> {
    let elapsed = (started.elapsed().as_nanos() + 500_000) / 1_000_000;
    Some(render(&status_timeout(budget, elapsed), as_json).unwrap_or(1))
}

fn render(report: &Value, as_json: bool) -> Option<i32> {
    if as_json {
        println!("{}", semctx_canonical::canonical_json(report).ok()?);
    } else {
        println!("{}", index_read::render_status_text(report)?);
    }
    if let Some(warning) = index_read::status_warning(report) {
        eprintln!("{warning}");
    }
    Some(if report["canRunHighRiskControl"].as_bool()? {
        0
    } else {
        3
    })
}
