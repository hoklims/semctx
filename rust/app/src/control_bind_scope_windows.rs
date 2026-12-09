use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

use crate::{
    index_read::{color_enabled, paint},
    mcp_dispatch::{
        control_frame_task::{FrameCommand, project_command},
        planning_input,
        reconciliation_input::{self, Admission},
    },
    plugin_status::metadata::unique_json_object_keys,
    readiness,
    semantic_slice::verify::reconciliation::{
        bind_scope::{self, BindingOutcome},
        plan_change::{self, PlanningOutcome},
        reconcile_clean,
    },
};

const INPUT_LIMIT: u64 = 1024 * 1024;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let [
        "control",
        verb @ ("bind-scope" | "frame-task" | "plan-change" | "reconcile-diff"),
        rest @ ..,
    ] = args.positionals()
    else {
        return None;
    };
    if std::env::var_os("SEMCTX_DEBUG").is_some_and(|value| value == "1") {
        return None;
    }
    let reconcile = *verb == "reconcile-diff";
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
    if (reconcile && (has("task-id") || has("input")))
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "task-id" | "input"))
    {
        return None;
    }
    let (label, usage) = match *verb {
        "frame-task" => (
            "framing input",
            "<change-id> --task-id <task-id> [--input <framing.json>]",
        ),
        "plan-change" => (
            "planner input",
            "<change-id> --task-id <task-id> --input <planner.json>",
        ),
        "reconcile-diff" => ("reconciliation input", "<input.json>"),
        _ => (
            "scope binding input",
            "<change-id> --task-id <task-id> [--input <bindings.json>]",
        ),
    };
    let positional = match rest {
        [value] if !value.is_empty() => *value,
        _ => {
            return Some(error(&format!(
                "Error: usage: semctx control {verb} {usage}"
            )));
        }
    };
    let task = args.flag_string("task-id").filter(|task| !task.is_empty());
    if !reconcile && task.is_none() {
        return Some(error("Error: --task-id is required"));
    }
    let raw = if reconcile {
        Some(positional)
    } else {
        args.flag_string("input")
    };
    if *verb == "plan-change" && raw.is_none_or(str::is_empty) {
        return Some(error("Error: --input is required"));
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None if !has("root") => PathBuf::from("."),
        _ => return None,
    };
    if !readiness::ordinary_path(&root) {
        return None;
    }
    let root = if root.is_absolute() {
        root
    } else {
        std::env::current_dir().ok()?.join(root)
    };
    if !root.is_absolute() || !readiness::ordinary_path(&root) {
        return None;
    }
    let raw = Path::new(raw?);
    if raw.as_os_str().is_empty() || !readiness::ordinary_path(raw) {
        return None;
    }
    let (directories, name) = input_parts(&root, raw)?;
    let read = || {
        let directories: Vec<&str> = directories.iter().map(String::as_str).collect();
        read_input(&root, &directories, &name)
    };
    let bytes = read()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    if unique_json_object_keys(&bytes) != Some(true) {
        return None;
    }
    let Some(fields) = value.as_object() else {
        read().filter(|current| current == &bytes)?;
        return Some(error(&format!("Error: {label} must be a JSON object")));
    };
    if reconcile {
        if !matches!(reconciliation_input::admit(&value), Admission::CleanSql) {
            return None;
        }
        read().filter(|current| current == &bytes)?;
        let bundle = &value["planningBundle"];
        let report = reconcile_clean::clean_report(&root, bundle)?;
        read().filter(|current| current == &bytes)?;
        println!("{}", canonical_json(&report).ok()?);
        return Some(if report["terminalStatus"] == "REALIZED" {
            0
        } else {
            3
        });
    }
    let reserved = ["schemaVersion", "taskFrameId", "changeId"]
        .into_iter()
        .filter(|key| fields.contains_key(*key))
        .collect::<Vec<_>>();
    if !reserved.is_empty() {
        read().filter(|current| current == &bytes)?;
        return Some(error(&format!(
            "Error: planner input must not redefine CLI-bound fields: {}",
            reserved.join(", ")
        )));
    }
    if *verb == "bind-scope" && (fields.len() != 1 || !fields.contains_key("explicitDiscoveries")) {
        return None;
    }
    let mut fields = fields.clone();
    fields.extend([
        ("schemaVersion".to_owned(), json!(1)),
        ("changeId".to_owned(), json!(positional)),
        ("taskFrameId".to_owned(), json!(task?)),
    ]);
    let command = Value::Object(fields);
    let command = if *verb == "frame-task" {
        let FrameCommand::Binding(command) = project_command(&command) else {
            return None;
        };
        command
    } else {
        command
    };
    read().filter(|current| current == &bytes)?;
    let unknown_coordinate = || {
        Some(format!(
            "TaskEnvelopeCompilationError: explicit discovery coordinate {} is absent from the sealed graph",
            command["explicitDiscoveries"][0]["coordinateId"].as_str()?
        ))
    };
    let outcome = if *verb == "plan-change" {
        if !planning_input::valid(&command) {
            return None;
        }
        match plan_change::outcome(&root, &command)? {
            PlanningOutcome::Bundle(bundle) => Ok(bundle),
            PlanningOutcome::UnknownCoordinate => Err(unknown_coordinate()?),
            PlanningOutcome::MissingRequiredEdit => Err(
                "Error: local_patch requires at least one required repository edit expectation"
                    .to_owned(),
            ),
            PlanningOutcome::SealedCoordinateMismatch() => {
                Err("Error: repository edit path does not match its sealed coordinate".to_owned())
            }
        }
    } else {
        match bind_scope::report(&root, &command)? {
            BindingOutcome::Report(report) => Ok(report),
            BindingOutcome::UnknownCoordinate => Err(unknown_coordinate()?),
        }
    };
    read().filter(|current| current == &bytes)?;
    match outcome {
        Ok(report) => {
            println!("{}", canonical_json(&report).ok()?);
            Some(0)
        }
        Err(message) => Some(error(&message)),
    }
}

fn input_parts(root: &Path, raw: &Path) -> Option<(Vec<String>, String)> {
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    let relative = joined.strip_prefix(root).ok()?;
    let mut names = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => names.push(name.to_str()?.to_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let name = names.pop()?;
    if name.is_empty() {
        return None;
    }
    Some((names, name))
}

fn read_input(root: &Path, directories: &[&str], name: &str) -> Option<Vec<u8>> {
    #[cfg(feature = "windows-change-open-preview")]
    let read = crate::anchored_local_read::windows::read_change_open_input(
        root,
        directories,
        name,
        INPUT_LIMIT,
    );
    #[cfg(not(feature = "windows-change-open-preview"))]
    let read =
        crate::anchored_local_read::windows::read_bounded(root, directories, name, INPUT_LIMIT);
    read.ok().flatten()
}

fn error(message: &str) -> i32 {
    eprintln!("{} {message}", paint("ERROR", 31, color_enabled()));
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_task_requires_a_task_id() {
        let code = run(&[
            OsString::from("control"),
            OsString::from("frame-task"),
            OsString::from("change.example"),
            OsString::from("--json"),
        ]);
        assert_eq!(code, Some(1));
    }

    #[test]
    fn short_name_input_stays_under_its_root() {
        let root = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\fixture");
        let raw = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\fixture\inputs\framing.json");
        let (directories, name) = input_parts(root, raw).unwrap();
        assert_eq!(directories, ["inputs"]);
        assert_eq!(name, "framing.json");
    }

    #[test]
    fn input_outside_the_root_is_refused() {
        let root = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\fixture");
        let raw = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\other\framing.json");
        assert!(input_parts(root, raw).is_none());
    }
}
