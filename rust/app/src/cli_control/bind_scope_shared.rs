use std::path::Path;

use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

use crate::{
    index_v2_shared::{color_enabled, paint},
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

pub(super) enum ParsedInvocation<'a> {
    Immediate(i32),
    Ready(Invocation<'a>),
}

pub(super) struct Invocation<'a> {
    pub(super) verb: &'a str,
    pub(super) reconcile: bool,
    pub(super) label: &'static str,
    pub(super) positional: &'a str,
    pub(super) task: Option<&'a str>,
    pub(super) raw_root: &'a Path,
    pub(super) raw_input: &'a Path,
}

pub(super) fn parse_invocation<'a>(utf8: &'a [&'a str]) -> Option<ParsedInvocation<'a>> {
    let args = parse_args(utf8);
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
        return Some(ParsedInvocation::Immediate(error(&format!(
            "Error: semctx control {verb} does not accept caller-selected Git refs: {}",
            forbidden.join(", ")
        ))));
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
            return Some(ParsedInvocation::Immediate(error(&format!(
                "Error: usage: semctx control {verb} {usage}"
            ))));
        }
    };
    let task = args.flag_string("task-id").filter(|task| !task.is_empty());
    if !reconcile && task.is_none() {
        return Some(ParsedInvocation::Immediate(error(
            "Error: --task-id is required",
        )));
    }
    let raw = if reconcile {
        Some(positional)
    } else {
        args.flag_string("input")
    };
    if *verb == "plan-change" && raw.is_none_or(str::is_empty) {
        return Some(ParsedInvocation::Immediate(error(
            "Error: --input is required",
        )));
    }
    let raw_root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !has("root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(raw_root) {
        return None;
    }
    let raw_input = Path::new(raw?);
    if raw_input.as_os_str().is_empty() || !readiness::ordinary_path(raw_input) {
        return None;
    }
    Some(ParsedInvocation::Ready(Invocation {
        verb,
        reconcile,
        label,
        positional,
        task,
        raw_root,
        raw_input,
    }))
}

pub(super) fn execute_invocation(
    invocation: &Invocation<'_>,
    root: &Path,
    bytes: &[u8],
    revalidate: impl Fn() -> Option<()>,
) -> Option<i32> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    if unique_json_object_keys(bytes) != Some(true) {
        return None;
    }
    let Some(fields) = value.as_object() else {
        revalidate()?;
        return Some(error(&format!(
            "Error: {} must be a JSON object",
            invocation.label
        )));
    };
    if invocation.reconcile {
        if !matches!(reconciliation_input::admit(&value), Admission::CleanSql) {
            return None;
        }
        revalidate()?;
        let bundle = &value["planningBundle"];
        let report = reconcile_clean::clean_report(root, bundle);
        #[cfg(any(unix, all(windows, target_arch = "x86_64")))]
        let report = report.or_else(|| {
            crate::semantic_slice::verify::reconciliation::reconcile_dirty::report(root, bundle)
        });
        let report = report?;
        revalidate()?;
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
        revalidate()?;
        return Some(error(&format!(
            "Error: planner input must not redefine CLI-bound fields: {}",
            reserved.join(", ")
        )));
    }
    if invocation.verb == "bind-scope"
        && (fields.len() != 1 || !fields.contains_key("explicitDiscoveries"))
    {
        return None;
    }
    let mut fields = fields.clone();
    fields.extend([
        ("schemaVersion".to_owned(), json!(1)),
        ("changeId".to_owned(), json!(invocation.positional)),
        ("taskFrameId".to_owned(), json!(invocation.task?)),
    ]);
    let command = Value::Object(fields);
    let command = if invocation.verb == "frame-task" {
        let FrameCommand::Binding(command) = project_command(&command) else {
            return None;
        };
        command
    } else {
        command
    };
    revalidate()?;
    let unknown_coordinate = || {
        Some(format!(
            "TaskEnvelopeCompilationError: explicit discovery coordinate {} is absent from the sealed graph",
            command["explicitDiscoveries"][0]["coordinateId"].as_str()?
        ))
    };
    let outcome = if invocation.verb == "plan-change" {
        if !planning_input::valid(&command) {
            return None;
        }
        match plan_change::outcome(root, &command)? {
            PlanningOutcome::Bundle(bundle) => Ok(bundle),
            PlanningOutcome::UnknownCoordinate => Err(unknown_coordinate()?),
            PlanningOutcome::MissingRequiredEdit => Err(
                "Error: local_patch requires at least one required repository edit expectation"
                    .to_owned(),
            ),
            #[cfg(all(unix, feature = "native-only"))]
            PlanningOutcome::SealedCoordinateMismatch(id) => Err(format!(
                "Error: repository edit {id} path does not match its sealed coordinate"
            )),
            #[cfg(not(all(unix, feature = "native-only")))]
            PlanningOutcome::SealedCoordinateMismatch() => {
                Err("Error: repository edit path does not match its sealed coordinate".to_owned())
            }
        }
    } else {
        match bind_scope::report(root, &command)? {
            BindingOutcome::Report(report) => Ok(report),
            BindingOutcome::UnknownCoordinate => Err(unknown_coordinate()?),
        }
    };
    revalidate()?;
    match outcome {
        Ok(report) => {
            println!("{}", canonical_json(&report).ok()?);
            Some(0)
        }
        Err(message) => Some(error(&message)),
    }
}

pub(super) fn error(message: &str) -> i32 {
    eprintln!("{} {message}", paint("ERROR", 31, color_enabled()));
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_parser_enforces_forbidden_git_refs_and_required_flags() {
        let forbidden = parse_invocation(&[
            "control",
            "bind-scope",
            "change.example",
            "--task-id",
            "task-1",
            "--base",
            "main",
        ]);
        assert!(matches!(forbidden, Some(ParsedInvocation::Immediate(1))));

        let missing_task = parse_invocation(&["control", "frame-task", "change.example", "--json"]);
        assert!(matches!(missing_task, Some(ParsedInvocation::Immediate(1))));

        let missing_input = parse_invocation(&[
            "control",
            "plan-change",
            "change.example",
            "--task-id",
            "task-1",
        ]);
        assert!(matches!(
            missing_input,
            Some(ParsedInvocation::Immediate(1))
        ));

        let reconcile_with_task =
            parse_invocation(&["control", "reconcile-diff", "in.json", "--task-id", "t1"]);
        assert!(reconcile_with_task.is_none());

        let ready = parse_invocation(&[
            "control",
            "plan-change",
            "change.example",
            "--task-id",
            "task-1",
            "--input",
            "planner.json",
            "--json",
        ]);
        match ready {
            Some(ParsedInvocation::Ready(inv)) => {
                assert_eq!(inv.verb, "plan-change");
                assert_eq!(inv.positional, "change.example");
                assert_eq!(inv.task, Some("task-1"));
                assert_eq!(inv.raw_input, Path::new("planner.json"));
                assert_eq!(inv.raw_root, Path::new("."));
            }
            _ => panic!("expected Ready invocation"),
        }
    }
}
