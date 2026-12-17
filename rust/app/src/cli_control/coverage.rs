use std::ffi::OsString;
use std::path::Path;

use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::json;

#[cfg(unix)]
use crate::anchored_local_read::open_nofollow_directory_chain;
use crate::{
    control_explain_cli::{bounded, refuse},
    mcp_dispatch::{control_coverage, control_traversal},
    readiness,
};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["control", "coverage", rest @ ..] = args.positionals() else {
        return None;
    };
    if rest.len() > 1
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "root"
                    | "json"
                    | "direction"
                    | "to"
                    | "max-depth"
                    | "max-results"
                    | "source-seal"
                    | "index-seal"
            )
        })
    {
        return None;
    }
    let Some(source) = rest.first().filter(|source| !source.is_empty()) else {
        return Some(refuse("usage: semctx control coverage <coordinate>", None));
    };
    let mut request = json!({"sourceId":source,"direction":"lift","targetLevel":6});
    if !control_traversal::valid_request(&request) {
        return Some(refuse(
            "coordinate must be qualified or a sha256 observed-hunk identity",
            Some(&json!({"coordinate":source})),
        ));
    }
    for (flag, field) in [("source-seal", "sourceSeal"), ("index-seal", "indexSeal")] {
        if let Some(value) = args.flag_string(flag) {
            request[field] = json!(value);
        }
    }
    if !control_coverage::valid_request(&request) {
        return None;
    }
    let direction = args.flag_string("direction").unwrap_or("lift");
    let target = match direction {
        "lift" => 6,
        "lower" => 0,
        _ => {
            return Some(refuse(
                "--direction must be 'lift' or 'lower'",
                Some(&json!({"value":direction})),
            ));
        }
    };
    request["direction"] = json!(direction);
    for (flag, field, minimum, maximum, fallback) in [
        ("to", "targetLevel", 0, 6, target),
        ("max-depth", "maxDepth", 0, 100, 8),
        ("max-results", "maxResults", 1, 10_000, 100),
    ] {
        match bounded(args.flag_string(flag), flag, minimum, maximum) {
            Ok(number) => request[field] = json!(number.unwrap_or(fallback)),
            Err(code) => return Some(code),
        }
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !args.flags().iter().any(|(name, _)| *name == "root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    #[cfg(unix)]
    let root = std::path::absolute(root).ok()?;
    #[cfg(unix)]
    let _anchor = open_nofollow_directory_chain(&root).ok()?;
    #[cfg(windows)]
    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
    #[cfg(windows)]
    let root = semctx_index_publication::canonical_repository_path(anchor.root_path()).ok()?;
    let report = control_coverage::report(&root, &request)?;
    let output = if args.flag_bool("json") {
        canonical_json(&report).ok()?
    } else {
        let terminal = report["terminalStatus"].as_str()?;
        let count = if report["payload"].is_null() {
            0
        } else {
            report["payload"]["coveredLevels"].as_array()?.len()
        };
        format!("{terminal}: {count} level(s) covered")
    };
    println!("{output}");
    Some(0)
}
