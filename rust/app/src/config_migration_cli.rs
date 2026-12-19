use crate::index_v2_shared::{color_enabled, paint};
use serde_json::Value;
use std::ffi::OsString;
use std::path::Path;

mod observation;
mod projection;

type PlanResult<T> = Result<T, &'static str>;
const INVALID_INPUT: &str = "INVALID_INPUT";
const INVALID_ARTIFACT: &str = "INVALID_ARTIFACT";
const UNSUPPORTED: &str = "outside native preview scope";
fn command(arguments: &[&str]) -> Result<(u8, Value), String> {
    let args = semctx_cli_args::parse_args(arguments);
    if !args.positionals().starts_with(&["migrate", "config"])
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "dry-run" | "proposal" | "format"))
    {
        return Err(UNSUPPORTED.into());
    }
    let has = |name| args.flags().iter().any(|(flag, _)| *flag == name);
    if has("root")
        && args
            .flag_string("root")
            .is_none_or(|value| value.trim().is_empty())
    {
        return Err("migrate config --root requires a non-empty path value".into());
    }
    let duplicate = args.duplicate_flags();
    if !duplicate.is_empty() {
        return Err(format!(
            "migrate config: option(s) given more than once: {}",
            duplicate
                .iter()
                .map(|name| format!("--{name}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(value) = args.flag_string("dry-run") {
        return Err(format!(
            "migrate config --dry-run takes no value, got '{value}'"
        ));
    }
    if has("format") && args.flag_string("format").is_none() {
        return Err("migrate config --format requires a value (text or json)".into());
    }
    let positionals = args.positionals();
    if positionals.len() > 2 {
        return Err(format!(
            "migrate config: unexpected extra argument(s): {}",
            positionals[2..].join(", ")
        ));
    }
    if let Some(format) = args.flag_string("format")
        && !matches!(format, "text" | "json")
    {
        return Err(format!(
            "migrate config --format must be 'text' or 'json', got '{format}'"
        ));
    }
    if args.flag_string("format") != Some("json") {
        return Err(UNSUPPORTED.into());
    }
    let proposal = args.flag_string("proposal").ok_or_else(|| {
        if has("proposal") {
            "migrate config --proposal requires a value"
        } else {
            "migrate config requires --proposal <repository-relative-json> (or --restore <run-id>)"
        }
    })?;
    observation::observe_plan(args.flag_string("root").map(Path::new), proposal)
        .map_err(str::to_owned)
}

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let arguments = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    match command(&arguments) {
        Ok((code, report)) => {
            println!("{}", serde_json::to_string_pretty(&report).ok()?);
            Some(i32::from(code))
        }
        Err(error) if error == UNSUPPORTED => None,
        Err(error) => {
            eprintln!("{} {error}", paint("ERROR", 31, color_enabled()));
            Some(2)
        }
    }
}
