use crate::{mcp_dispatch::control_graph, readiness};
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use std::ffi::OsString;
use std::path::Path;

pub(crate) fn run(args: &[OsString]) -> Option<String> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["control", "graph"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !args.flags().iter().any(|(name, _)| *name == "root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let report = control_graph::descriptive_report(root)?;
    if args.flag_bool("json") {
        canonical_json(&report).ok()
    } else {
        let count = if report["payload"].is_null() {
            0
        } else {
            report["payload"]["nodes"].as_array()?.len()
        };
        Some(format!("{count} coordinate(s)"))
    }
}
