use std::ffi::OsString;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::fstat;
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

use crate::{
    anchored_local_read::{
        RetainedInput, locate_current_dir, open_nofollow_directory_chain, same_node,
    },
    index_read::{color_enabled, paint},
    mcp_dispatch::control_frame_task::{FrameCommand, project_command},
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
    let ["control", verb @ ("bind-scope" | "frame-task"), rest @ ..] = args.positionals() else {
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
            "Error: semctx control {verb} does not accept caller-selected Git refs: {}",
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
    let (label, file_hint) = if *verb == "frame-task" {
        ("framing input", "framing.json")
    } else {
        ("scope binding input", "bindings.json")
    };
    let id = match rest {
        [id] if !id.is_empty() => id,
        _ => {
            return Some(error(&format!(
                "Error: usage: semctx control {verb} <change-id> --task-id <task-id> [--input <{file_hint}>]"
            )));
        }
    };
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
    let (root, root_chain) = if root.is_absolute() {
        (root.to_owned(), open_nofollow_directory_chain(root).ok()?)
    } else {
        let (cwd, held) = locate_current_dir(Path::new("."), std::env::current_dir).ok()?;
        root_from_cwd(&cwd, &held, root)?
    };
    let raw = Path::new(args.flag_string("input")?);
    if raw.as_os_str().is_empty() || !readiness::ordinary_path(raw) {
        return None;
    }
    let path = root.join(raw);
    let parent = path.parent()?;
    let filename = path.file_name()?;
    let chain = input_chain(&root, &root_chain, parent)?;
    let input = RetainedInput::open(chain.last()?.as_fd(), filename).ok()?;
    let revalidate = || revalidate_inputs(&root, &root_chain, &path, &chain, &input);
    let value: Value = serde_json::from_slice(&input.bytes).ok()?;
    if unique_json_object_keys(&input.bytes) != Some(true) {
        return None;
    }
    let Some(fields) = value.as_object() else {
        revalidate()?;
        return Some(error(&format!("Error: {label} must be a JSON object")));
    };
    let reserved = ["schemaVersion", "taskFrameId", "changeId"]
        .into_iter()
        .filter(|key| fields.contains_key(*key))
        .collect::<Vec<_>>();
    if !reserved.is_empty() {
        revalidate()?;
        return Some(error(&format!(
            "Error: planner input must not redefine CLI-bound fields: {}",
            reserved.join(", ")
        )));
    }
    let command = if *verb == "frame-task" {
        let mut fields = fields.clone();
        fields.extend([
            ("schemaVersion".to_owned(), json!(1)),
            ("changeId".to_owned(), json!(id)),
            ("taskFrameId".to_owned(), json!(task)),
        ]);
        let FrameCommand::Binding(command) = project_command(&Value::Object(fields)) else {
            return None;
        };
        command
    } else {
        if fields.len() != 1 {
            return None;
        }
        json!({
            "schemaVersion": 1,
            "changeId": id,
            "taskFrameId": task,
            "explicitDiscoveries": fields.get("explicitDiscoveries")?,
        })
    };
    revalidate()?;
    let outcome = report(&root, &command)?;
    revalidate()?;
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

fn same_directory(left: &OwnedFd, right: &OwnedFd) -> bool {
    fstat(left)
        .ok()
        .zip(fstat(right).ok())
        .is_some_and(|(left, right)| same_node(&left, &right))
}

fn same_chain(held: &[OwnedFd], current: &[OwnedFd]) -> bool {
    held.len() == current.len()
        && held
            .iter()
            .zip(current)
            .all(|(left, right)| same_directory(left, right))
}

fn root_from_cwd(cwd: &Path, held: &OwnedFd, relative: &Path) -> Option<(PathBuf, Vec<OwnedFd>)> {
    let root = cwd.join(relative).components().collect::<PathBuf>();
    let chain = open_nofollow_directory_chain(&root).ok()?;
    same_directory(held, chain.get(cwd.components().count().checked_sub(1)?)?)
        .then_some((root, chain))
}

fn input_chain(root: &Path, held_root: &[OwnedFd], parent: &Path) -> Option<Vec<OwnedFd>> {
    let chain = open_nofollow_directory_chain(parent).ok()?;
    if parent.starts_with(root) && !same_chain(held_root, chain.get(..held_root.len())?) {
        return None;
    }
    Some(chain)
}

fn revalidate_inputs(
    root: &Path,
    held_root: &[OwnedFd],
    path: &Path,
    held_input: &[OwnedFd],
    input: &RetainedInput,
) -> Option<()> {
    let current_root = open_nofollow_directory_chain(root).ok()?;
    if !same_chain(held_root, &current_root) {
        return None;
    }
    let current_input = input_chain(root, held_root, path.parent()?)?;
    if !same_chain(held_input, &current_input) {
        return None;
    }
    input
        .matches(RetainedInput::open(current_input.last()?.as_fd(), path.file_name()?).ok()?)
        .ok()?
        .then_some(())
}

fn error(message: &str) -> i32 {
    eprintln!("{} {message}", paint("ERROR", 31, color_enabled()));
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn held_cwd_is_checked_before_observing_the_named_root() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?.join("root");
        fs::create_dir(&root)?;
        let (named, held) = locate_current_dir(&root, || {
            fs::rename(&root, root.with_extension("retired"))?;
            fs::create_dir(&root)?;
            Ok(root.clone())
        })?;
        assert!(root_from_cwd(&named, &held, Path::new(".")).is_none());
        Ok(())
    }

    #[test]
    fn input_must_still_belong_to_the_held_root_and_generation() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?.join("root");
        let parent = root.join("inputs");
        let path = parent.join("bindings.json");
        fs::create_dir_all(&parent)?;
        fs::write(&path, b"{}")?;
        let held_root = open_nofollow_directory_chain(&root)?;
        let held_input = input_chain(&root, &held_root, &parent).unwrap();
        let input = RetainedInput::open(
            held_input.last().unwrap().as_fd(),
            path.file_name().unwrap(),
        )?;
        assert!(revalidate_inputs(&root, &held_root, &path, &held_input, &input).is_some());
        let replacement = parent.join("same-bytes");
        fs::write(&replacement, b"{}")?;
        fs::rename(replacement, &path)?;
        assert!(revalidate_inputs(&root, &held_root, &path, &held_input, &input).is_none());
        fs::rename(&root, root.with_extension("retired"))?;
        fs::create_dir_all(&parent)?;
        fs::write(&path, b"{}")?;
        assert!(input_chain(&root, &held_root, &parent).is_none());
        Ok(())
    }
}
