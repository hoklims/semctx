use crate::{index_read, index_record};
use semctx_cli_args::parse_args;
use semctx_verification_state_native::capture_recordable_git_observation;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::Path;

const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) enum Outcome {
    Report { stdout: String, exit: i32 },
    WriteFailed(io::Error),
}

impl Outcome {
    pub(crate) fn write(self) -> i32 {
        match self {
            Self::Report { stdout, exit } => {
                println!("{stdout}");
                exit
            }
            Self::WriteFailed(error) => {
                let label = if io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
                {
                    "\x1b[31mERROR\x1b[0m"
                } else {
                    "ERROR"
                };
                eprintln!("{label} [IO_ERROR] failed to write verification state: {error}");
                1
            }
        }
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<Outcome> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["verify", "diff"]
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "json" | "format" | "root" | "fail-on" | "strict" | "record"
            )
        })
    {
        return None;
    }
    let has = |name| args.flags().iter().any(|(key, _)| *key == name);
    if (has("format") && args.flag_string("format") != Some("json"))
        || (!has("format") && !args.flag_bool("json"))
    {
        return None;
    }
    let fail_on = if args.flag_bool("strict") {
        "warn"
    } else if has("fail-on") {
        args.flag_string("fail-on")
            .filter(|flag| matches!(*flag, "block" | "warn" | "none"))?
    } else {
        "block"
    };
    let root = Path::new(if has("root") {
        args.flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))?
    } else {
        "."
    });
    let baseline = if args.flag_bool("record") {
        Some(index_record::Baseline::capture(root)?)
    } else {
        None
    };
    let before = VerificationInputs::observe(root)?;
    let mut report =
        index_record::verify_worktree(root, &before.git, &before.capture, &before.rows).ok()?;
    if matches!(before.binding, Binding::Stale(_)) {
        report["unknowns"]
            .as_array_mut()?
            .push(json!(index_read::STALE_BASELINE_UNKNOWN));
    }
    let stdout = serde_json::to_string_pretty(&report).ok()?;
    let verdict = report["verdict"].as_str()?;
    let after = VerificationInputs::observe(root)?;
    if before != after
        || baseline
            .as_ref()
            .is_some_and(|baseline| !baseline.still_matches(root))
    {
        return None;
    }
    if let Some(baseline) = baseline {
        let recorded_at = time::OffsetDateTime::now_utc()
            .format(ISO_MILLISECONDS)
            .ok()?;
        let input = json!({
            "before": before.git.0, "after": after.git.0,
            "analyzedSourceHash": before.git.0["analyzedSourceHash"],
            "verdict": verdict, "recordedAt": recorded_at,
        });
        if let Err(error) = baseline.write(root, &input.to_string()) {
            return Some(Outcome::WriteFailed(error));
        }
    }
    let failed =
        (verdict == "BLOCK" && fail_on != "none") || (verdict == "WARN" && fail_on == "warn");
    Some(Outcome::Report {
        stdout,
        exit: if failed { 3 } else { 0 },
    })
}

#[derive(PartialEq)]
struct VerificationInputs {
    git: (Value, Vec<u8>),
    capture: Value,
    rows: Value,
    binding: Binding,
}

#[derive(PartialEq)]
enum Binding {
    Current(Value),
    Stale(String),
}

impl VerificationInputs {
    fn observe(root: &Path) -> Option<Self> {
        let git = capture_recordable_git_observation(root).ok()?;
        let capture = semctx_sql_index::capture(root).ok()?;
        index_record::validate_change_scope(&git.1, &capture).ok()?;
        let version = index_read::tool_version()?;
        if let Ok(stale) = index_read::read_stale_sql_index(root, &git.0, &capture, &version) {
            return Some(Self {
                git,
                capture,
                rows: stale.rows,
                binding: Binding::Stale(stale.binding),
            });
        }
        let report = index_read::mcp_status(root)?;
        if report["canRunHighRiskControl"] != true {
            return None;
        }
        let seal = report["freshnessSeal"].clone();
        let version = seal["toolVersion"].as_str()?;
        let prepared =
            semctx_sql_index::prepare_index(root, &capture, seal["indexedAt"].as_str()?, version)
                .ok()?;
        if prepared.seal != seal || git.0["headCommit"] != seal["headAtCapture"] {
            return None;
        }
        let rows = index_record::check_rebuilt_index(root, &prepared).ok()?;
        Some(Self {
            git,
            capture,
            rows,
            binding: Binding::Current(seal),
        })
    }
}
