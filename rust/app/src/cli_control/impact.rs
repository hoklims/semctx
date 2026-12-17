use crate::{
    control_explain_cli::{bounded, refuse},
    mcp_dispatch::control_impact,
    readiness,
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
    let ["control", "impact", sources @ ..] = args.positionals() else {
        return None;
    };
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "max-depth" | "max-results"))
    {
        return None;
    }
    if sources.is_empty() {
        return Some(refuse(
            "usage: semctx control impact <qualified-id> [<qualified-id> ...]",
            None,
        ));
    }
    if let Some(source) = sources
        .iter()
        .find(|source| !control_impact::valid_arguments(&json!({"sourceIds": [source]})))
    {
        return Some(refuse(
            "impact ids must be qualified repo: or semantic: coordinates",
            Some(&json!({"sourceId": source})),
        ));
    }
    let mut request = json!({"sourceIds": sources});
    for (flag, field, minimum, maximum) in [
        ("max-depth", "maxDepth", 0, 100),
        ("max-results", "maxResults", 1, 10_000),
    ] {
        match bounded(args.flag_string(flag), flag, minimum, maximum) {
            Ok(Some(number)) => request[field] = json!(number),
            Ok(None) => (),
            Err(code) => return Some(code),
        }
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let observed_root = semctx_index_publication::canonical_repository_path(root);
    let report = control_impact::report(observed_root.as_deref().unwrap_or(root), &request)?;
    let output = if args.flag_bool("json") {
        canonical_json(&report).ok()?
    } else {
        let terminal = report["terminalStatus"].as_str()?;
        let count = if report["payload"].is_null() {
            0
        } else {
            report["payload"]["affected"].as_array()?.len()
        };
        format!("{terminal}: {count} affected coordinate(s)")
    };
    println!("{output}");
    Some(0)
}
