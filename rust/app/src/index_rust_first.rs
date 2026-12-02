use std::ffi::OsString;
use std::path::Path;

use crate::index_read;
use semctx_cli_args::{FlagValue, parse_args};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    let command = *parsed.positionals().first()?;
    if !matches!(command, "index" | "status")
        || !parsed
            .flags()
            .iter()
            .any(|(name, _)| *name == "rust-index-preview")
    {
        return None;
    }
    let valid_flags = parsed.flags().iter().all(|(name, value)| match *name {
        "json" | "rust-index-preview" => *value == FlagValue::Present,
        "record" => command == "index" && *value == FlagValue::Present,
        "root" => value
            .as_str()
            .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
        _ => false,
    });
    let as_json = parsed.flag_bool("json");
    let args_match = parsed.positionals() == [command]
        && parsed.duplicate_flags().is_empty()
        && (command == "status" || as_json)
        && valid_flags;
    if !args_match {
        let usage = if command == "status" {
            "status --rust-index-preview [--json] [--root <path>]"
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
