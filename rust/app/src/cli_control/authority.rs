use crate::{
    control_explain_cli::bounded, index_read, mcp_dispatch::altitude_authority::Altitude,
    mcp_read_only::unavailable_control_status, readiness,
};
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::json;
use std::ffi::OsString;
use std::path::Path;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["control", "authority"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "altitude"))
    {
        return None;
    }
    let required = match bounded(args.flag_string("altitude"), "altitude", 0, 6) {
        Ok(value) => value.unwrap_or(0),
        Err(code) => return Some(code),
    };
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !args.flags().iter().any(|(name, _)| *name == "root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let status = unavailable_control_status(root).or_else(|| index_read::mcp_status(root))?;
    let report = Altitude::parse(&json!(required))?.report(&status)?;
    let autonomous = report["allowsAutonomousWrite"].as_bool()?;
    let output = if args.flag_bool("json") {
        canonical_json(&report).ok()?
    } else {
        let obligations = report["obligations"]
            .as_array()?
            .iter()
            .map(|obligation| obligation.as_str())
            .collect::<Option<Vec<_>>>()?;
        let regime = report["regime"].as_str()?;
        let write = if autonomous { "yes" } else { "no" };
        let rationale = report["rationale"].as_str()?;
        format!(
            "L{required} {regime} (autonomous write: {write})\n  obligations: {}\n  {rationale}",
            obligations.join(", "),
        )
    };
    println!("{output}");
    Some(if autonomous { 0 } else { 3 })
}
