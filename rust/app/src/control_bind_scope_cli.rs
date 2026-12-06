use std::ffi::OsString;
use std::os::fd::AsFd;
use std::path::Path;

use rustix::fs::fstat;
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

use crate::{
    anchored_local_read::{RetainedInput, open_nofollow_directory_chain, same_node},
    index_read::{color_enabled, paint},
    plugin_status::metadata::unique_json_object_keys,
    readiness,
    semantic_slice::verify::reconciliation::bind_scope::{BindingOutcome, report},
};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["control", "bind-scope", rest @ ..] = args.positionals() else {
        return None;
    };
    if std::env::var_os("SEMCTX_DEBUG").is_some_and(|value| value == "1") {
        return None;
    }
    let has = |flag: &str| args.flags().iter().any(|(name, _)| *name == flag);
    let forbidden = ["base", "head", "base-ref", "head-ref", "baseRef", "headRef"]
        .into_iter()
        .filter(|flag| has(flag))
        .map(|flag| format!("--{flag}"))
        .collect::<Vec<_>>();
    if !forbidden.is_empty() {
        return Some(error(&format!(
            "Error: semctx control bind-scope does not accept caller-selected Git refs: {}",
            forbidden.join(", ")
        )));
    }
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "task-id" | "input"))
    {
        return None;
    }
    let [id] = rest else {
        return Some(error(
            "Error: usage: semctx control bind-scope <change-id> --task-id <task-id> [--input <bindings.json>]",
        ));
    };
    if id.is_empty() {
        return Some(error(
            "Error: usage: semctx control bind-scope <change-id> --task-id <task-id> [--input <bindings.json>]",
        ));
    }
    let Some(task) = args.flag_string("task-id").filter(|task| !task.is_empty()) else {
        return Some(error("Error: --task-id is required"));
    };
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !has("root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let root = std::path::absolute(root).ok()?;
    let root_chain = open_nofollow_directory_chain(&root).ok()?;
    let raw = Path::new(args.flag_string("input")?);
    if raw.as_os_str().is_empty() || !readiness::ordinary_path(raw) {
        return None;
    }
    let path = root.join(raw);
    let parent = path.parent()?;
    let filename = path.file_name()?;
    let chain = open_nofollow_directory_chain(parent).ok()?;
    let input = RetainedInput::open(chain.last()?.as_fd(), filename).ok()?;
    let value: Value = serde_json::from_slice(&input.bytes).ok()?;
    if unique_json_object_keys(&input.bytes) != Some(true) {
        return None;
    }
    let Some(fields) = value.as_object() else {
        return Some(error("Error: scope binding input must be a JSON object"));
    };
    let reserved = ["schemaVersion", "taskFrameId", "changeId"]
        .into_iter()
        .filter(|key| fields.contains_key(*key))
        .collect::<Vec<_>>();
    if !reserved.is_empty() {
        return Some(error(&format!(
            "Error: planner input must not redefine CLI-bound fields: {}",
            reserved.join(", ")
        )));
    }
    if fields.len() != 1 {
        return None;
    }
    let command = json!({
        "schemaVersion": 1,
        "changeId": id,
        "taskFrameId": task,
        "explicitDiscoveries": fields.get("explicitDiscoveries")?,
    });
    let outcome = report(&root, &command)?;
    let revalidate_chain = |path, held: &[std::os::fd::OwnedFd]| {
        let current = open_nofollow_directory_chain(path).ok()?;
        (held.len() == current.len()
            && held.iter().zip(&current).all(|(left, right)| {
                fstat(left)
                    .ok()
                    .zip(fstat(right).ok())
                    .is_some_and(|(left, right)| same_node(&left, &right))
            }))
        .then_some(current)
    };
    revalidate_chain(&root, &root_chain)?;
    let current = revalidate_chain(parent, &chain)?;
    if !input
        .matches(RetainedInput::open(current.last()?.as_fd(), filename).ok()?)
        .ok()?
    {
        return None;
    }
    match outcome {
        BindingOutcome::Report(report) => {
            println!("{}", canonical_json(&report).ok()?);
            Some(0)
        }
        BindingOutcome::UnknownCoordinate => Some(error(&format!(
            "TaskEnvelopeCompilationError: explicit discovery coordinate {} is absent from the sealed graph",
            command["explicitDiscoveries"][0]["coordinateId"].as_str()?
        ))),
    }
}

fn error(message: &str) -> i32 {
    eprintln!("{} {message}", paint("ERROR", 31, color_enabled()));
    1
}
