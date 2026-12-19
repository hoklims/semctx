use std::ffi::OsString;
use std::path::Path;

use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

use super::input_file::{read_json_object, resolve_input_path};
#[cfg(unix)]
use crate::anchored_local_read::open_nofollow_directory_chain;
#[cfg(windows)]
use crate::anchored_local_read::windows::admitted_repository_root;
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
            .any(|(name, _)| !matches!(*name, "root" | "target" | "delta" | "json"))
    {
        return None;
    }
    let Some(change_id) = rest.first().filter(|id| !id.is_empty()) else {
        return Some(refuse("usage: semctx control plan <change-id>", None));
    };
    let has = |flag: &str| args.flags().iter().any(|(name, _)| *name == flag);
    let target_file = match args.flag_string("target") {
        Some(path) if !path.is_empty() => Some(path),
        None if !has("target") => None,
        _ => return Some(refuse("--target requires a file path", None)),
    };
    let delta_file = match args.flag_string("delta") {
        Some(path) if !path.is_empty() => Some(path),
        None if !has("delta") => None,
        _ => return Some(refuse("--delta requires a file path", None)),
    };
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !has("root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    #[cfg(unix)]
    let root = std::path::absolute(root).ok()?;
    #[cfg(unix)]
    let _root_anchor = open_nofollow_directory_chain(&root).ok()?;
    #[cfg(windows)]
    let root = admitted_repository_root(&std::path::absolute(root).ok()?)?;

    let target = match target_file {
        Some(file) => match read_validated_file(
            &root,
            file,
            "target architecture",
            control_plan::validate_target,
        ) {
            Ok(value) => Some(value),
            Err(code) => return Some(code),
        },
        None => None,
    };
    let delta = match delta_file {
        Some(file) => match read_validated_file(
            &root,
            file,
            "architecture delta",
            control_plan::validate_delta,
        ) {
            Ok(value) => Some(value),
            Err(code) => return Some(code),
        },
        None => None,
    };
    if delta.is_some() && target.is_none() {
        return Some(refuse(
            "delta requires an explicit target architecture",
            None,
        ));
    }

    #[cfg(windows)]
    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(&root).ok()?;
    #[cfg(windows)]
    let root = semctx_index_publication::canonical_repository_path(anchor.root_path()).ok()?;

    let mut request = json!({"changeId": change_id});
    if let Some(target) = target {
        request["target"] = target;
    }
    if let Some(delta) = delta {
        request["delta"] = delta;
    }
    let report = control_plan::report(&root, &request)?;
    match report["readinessError"].as_str() {
        Some("INVALID_TASK_INPUT") => {
            if let Some(message) = report["message"].as_str() {
                return Some(refuse(message, None));
            }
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

fn read_validated_file(
    root: &Path,
    file: &str,
    label: &str,
    validate: fn(&Value) -> Option<Value>,
) -> Result<Value, i32> {
    let path = resolve_input_path(root, Path::new(file));
    let raw = read_json_object(&path, label)?;
    validate(&raw).ok_or_else(|| {
        refuse(
            &format!("{label} file failed Plane C schema validation"),
            Some(&json!({"path": path.to_string_lossy()})),
        )
    })
}
