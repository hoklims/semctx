#[cfg(unix)]
use std::ffi::OsString;
use std::path::Path;

use crate::index_read;
#[cfg(unix)]
use crate::verify_clean;
#[cfg(unix)]
use semctx_cli_args::{FlagValue, parse_args};
#[cfg(unix)]
use semctx_index_health_projection::project_index_health_data;
#[cfg(unix)]
use serde_json::json;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::run;

#[cfg(unix)]
pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    let command = *parsed.positionals().first()?;
    let explicit = parsed
        .flags()
        .iter()
        .any(|(name, _)| *name == "rust-index-preview");
    let ordinary = cfg!(feature = "rust-ordinary-record-preview")
        && !explicit
        && command == "index"
        && parsed.flag_bool("record");
    if !matches!(command, "index" | "status" | "index-health" | "verify")
        || (!explicit && !ordinary)
    {
        return None;
    }
    if command == "verify" {
        return Some(verification(&parsed));
    }
    let valid_flags = parsed.flags().iter().all(|(name, value)| match *name {
        "json" | "rust-index-preview" => *value == FlagValue::Present,
        "summary" => {
            command == "index-health" && parsed.flag_bool("json") && *value == FlagValue::Present
        }
        "record" => command == "index" && *value == FlagValue::Present,
        "root" => value
            .as_str()
            .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
        _ => false,
    });
    let as_json = parsed.flag_bool("json");
    let args_match = parsed.positionals() == [command]
        && parsed.duplicate_flags().is_empty()
        && (command != "index" || as_json || ordinary)
        && valid_flags;
    if !args_match {
        if ordinary {
            return None;
        }
        let usage = if command == "status" {
            "status --rust-index-preview [--json] [--root <path>]"
        } else if command == "index-health" {
            "index-health --rust-index-preview [--json [--summary]] [--root <path>]"
        } else {
            "index --json --rust-index-preview [--record] [--root <path>]"
        };
        eprintln!("semctx: expected {usage}");
        return Some(2);
    }
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let Some(version) = index_read::tool_version() else {
        eprintln!("semctx: Rust {command} preview: missing app services version");
        return Some(1);
    };
    if command == "status" {
        return Some(status(root, &version, as_json));
    }
    if command == "index-health" {
        return Some(health(root, &version, as_json, parsed.flag_bool("summary")));
    }
    if ordinary {
        use crate::index_record::Outcome;
        use semctx_rust_markdown_observe::FirstRecordOutcome;

        return Some(
            match semctx_rust_markdown_observe::try_index_first_record(root, &version)? {
                Ok(FirstRecordOutcome::Recorded {
                    payload,
                    destination,
                }) => Outcome::Recorded {
                    payload,
                    destination,
                    json: as_json,
                }
                .write(),
                Ok(FirstRecordOutcome::IndexPublishedWithoutEvidence(error)) => {
                    Outcome::Rebuilt(error.to_string()).write()
                }
                Err(error) => {
                    eprintln!("semctx: Rust index preview: {error}");
                    1
                }
            },
        );
    }
    let result = if parsed.flag_bool("record") {
        semctx_rust_markdown_observe::index_first_record(root, &version)
    } else {
        semctx_rust_markdown_observe::index_first(root, &version)
    };
    Some(match result {
        Ok(payload) => {
            println!("{payload:#}");
            if payload["verification"]["report"]["verdict"] == "BLOCK" {
                3
            } else {
                0
            }
        }
        Err(error) => {
            eprintln!("semctx: Rust index preview: {error}");
            1
        }
    })
}

fn status(root: &Path, version: &str, as_json: bool) -> i32 {
    let seal = match semctx_rust_markdown_observe::observe_sealed_status(
        root,
        version,
        index_read::canonical_recorded_time,
    ) {
        Ok(seal) => seal,
        Err(error) => {
            eprintln!("semctx: Rust status preview: {error}");
            return 1;
        }
    };
    let Some((report, warning, code)) = index_read::status_report(seal)
        .ok()
        .and_then(|report| index_read::render_status(&report, as_json))
    else {
        eprintln!("semctx: Rust status preview: invalid status report");
        return 1;
    };
    println!("{report}");
    if let Some(warning) = warning {
        eprintln!("{warning}");
    }
    code
}

#[cfg(unix)]
fn health(root: &Path, version: &str, as_json: bool, summary: bool) -> i32 {
    fn report(
        root: &Path,
        version: &str,
        as_json: bool,
        summary: bool,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let (seal, plane) = semctx_rust_markdown_observe::observe_sealed_health_inputs(
            root,
            version,
            index_read::canonical_recorded_time,
        )?;
        let status = index_read::status_report(seal)?;
        let health = index_read::rust_index_health(&status, &plane)?;
        if health["coverage"]["status"] != "partial" {
            return Err("unsupported Rust index-health coverage".into());
        }
        if summary {
            let projected = project_index_health_data(health, json!({}))?;
            return Ok(semctx_canonical::canonical_json(&projected["report"])?);
        }
        if as_json {
            return Ok(serde_json::to_string_pretty(&health)?);
        }
        index_read::render_health_text(&health, index_read::color_enabled())
            .ok_or_else(|| "invalid index-health report".into())
    }
    match report(root, version, as_json, summary) {
        Ok(rendered) => {
            println!("{rendered}");
            2
        }
        Err(error) => {
            eprintln!("semctx: Rust index-health preview: {error}");
            1
        }
    }
}

#[cfg(unix)]
fn verification(parsed: &semctx_cli_args::ParsedArgs<'_>) -> i32 {
    let flags_valid = parsed.flags().iter().all(|(name, value)| match *name {
        "json" | "strict" | "rust-index-preview" => *value == FlagValue::Present,
        "root" => value
            .as_str()
            .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
        _ => false,
    });
    if parsed.positionals() != ["verify", "diff"]
        || !parsed.duplicate_flags().is_empty()
        || !flags_valid
    {
        eprintln!(
            "semctx: expected verify diff --rust-index-preview [--json] [--strict] [--root <path>]"
        );
        return 2;
    }
    let Some(version) = index_read::tool_version() else {
        eprintln!("semctx: Rust verify diff preview: missing app services version");
        return 1;
    };
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let report = match semctx_rust_markdown_observe::observe_recorded_verification(
        root,
        &version,
        index_read::canonical_recorded_time,
    ) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("semctx: Rust verify diff preview: {error}");
            return 1;
        }
    };
    if report["verdict"] != "PASS" || report["changedFiles"] != json!([]) {
        eprintln!("semctx: Rust verify diff preview: unsupported clean verification report");
        return 1;
    }
    let output = if parsed.flag_bool("json") {
        serde_json::to_string_pretty(&report)
            .ok()
            .map(|text| (text, None))
    } else {
        verify_clean::render_text(&report, 0, index_read::color_enabled())
    };
    let Some((stdout, stderr)) = output else {
        eprintln!("semctx: Rust verify diff preview: invalid verification report");
        return 1;
    };
    println!("{stdout}");
    if let Some(stderr) = stderr {
        eprintln!("{stderr}");
    }
    0
}
