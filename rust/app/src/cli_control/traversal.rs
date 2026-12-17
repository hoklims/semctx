use crate::{
    control_explain_cli::{bounded, refuse},
    mcp_dispatch::control_traversal,
    readiness,
};
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::json;
use std::ffi::OsString;
use std::path::PathBuf;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["control", "traversal", rest @ ..] = args.positionals() else {
        return None;
    };
    if !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "root" | "json" | "direction" | "to" | "max-depth" | "max-results"
            )
        })
    {
        return None;
    }
    let Some(source) = rest.first().filter(|source| !source.is_empty()) else {
        return Some(refuse("usage: semctx control traversal <coordinate>", None));
    };
    let mut request = json!({"sourceId": source, "targetLevel": 6, "direction": "lift"});
    if !control_traversal::valid_request(&request) {
        return Some(refuse(
            "coordinate must be qualified or a sha256 observed-hunk identity",
            Some(&json!({"coordinate": source})),
        ));
    }
    let direction = args.flag_string("direction").unwrap_or("lift");
    if !matches!(direction, "lift" | "lower") {
        return Some(refuse(
            "--direction must be 'lift' or 'lower'",
            Some(&json!({"value": direction})),
        ));
    }
    request["direction"] = json!(direction);
    request["targetLevel"] = json!(if direction == "lift" { 6 } else { 0 });
    for (flag, field, minimum, maximum) in [
        ("to", "targetLevel", 0, 6),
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
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    if !readiness::ordinary_path(&root) {
        return None;
    }
    let observed_root =
        semctx_index_publication::canonical_repository_path(&root).unwrap_or_else(|_| root.clone());
    let report = control_traversal::report(&observed_root, &request)?;
    let output = if args.flag_bool("json") {
        canonical_json(&report).ok()?
    } else {
        let terminal = report["terminalStatus"].as_str()?;
        let count = if report["payload"].is_null() {
            0
        } else {
            report["payload"]["paths"].as_array()?.len()
        };
        format!("{terminal}: {count} path(s)")
    };
    println!("{output}");
    Some(0)
}
