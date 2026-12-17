use std::ffi::OsString;
use std::path::Path;

use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::json;

#[cfg(unix)]
use crate::anchored_local_read::open_nofollow_directory_chain;
use crate::{control_explain_cli::refuse, mcp_dispatch::control_plan, readiness};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["control", "plan", rest @ ..] = args.positionals() else {
        return None;
    };
    if rest.len() > 1
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let Some(change_id) = rest.first().filter(|id| !id.is_empty()) else {
        return Some(refuse("usage: semctx control plan <change-id>", None));
    };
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
    let report = control_plan::report(&root, &json!({"changeId": change_id}))?;
    match report["readinessError"].as_str() {
        Some("INVALID_TASK_INPUT") => {
            return Some(refuse(
                &format!("change contract not found: {change_id}"),
                Some(&json!({"changeId": change_id})),
            ));
        }
        Some(_) => return None,
        None => (),
    }
    let output = if args.flag_bool("json") {
        canonical_json(&report).ok()?
    } else {
        let plan = &report["plan"];
        let status = plan["status"].as_str()?;
        let id = plan["id"].as_str()?;
        match plan.get("blockedReason") {
            Some(reason) => format!("{status} {id}: {}", reason.as_str()?),
            None => format!("{status} {id}"),
        }
    };
    println!("{output}");
    Some(0)
}
