use std::ffi::OsString;
use std::path::Path;

use semctx_cli_args::parse_args;
use serde_json::Value;

use super::input_file::{read_json_object, resolve_input_path};
use crate::{
    control_explain_cli::{control_error, refuse},
    readiness,
};

const FORBIDDEN_SOURCE_STATE_FLAGS: &[&str] =
    &["base", "head", "base-ref", "head-ref", "baseRef", "headRef"];

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["control", "target-propose", extra @ ..] = args.positionals() else {
        return None;
    };
    if !evaluator_available() {
        return None;
    }
    if !extra.is_empty() {
        return Some(refuse(
            "usage: semctx control target-propose --input <proposal.json>",
            None,
        ));
    }
    let forbidden: Vec<String> = FORBIDDEN_SOURCE_STATE_FLAGS
        .iter()
        .filter(|name| args.flags().iter().any(|(flag, _)| flag == *name))
        .map(|name| format!("--{name}"))
        .collect();
    if !forbidden.is_empty() {
        return Some(refuse(
            &format!(
                "semctx control target-propose does not accept caller-selected Git refs: {}",
                forbidden.join(", ")
            ),
            None,
        ));
    }
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "input" | "json"))
    {
        return None;
    }
    let Some(input) = args.flag_string("input").filter(|v| !v.is_empty()) else {
        return Some(refuse("--input is required", None));
    };
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !args.flags().iter().any(|(name, _)| *name == "root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let root = std::path::absolute(root).ok()?;
    let input_path = resolve_input_path(&root, Path::new(input));
    let command = match read_json_object(&input_path, "target proposal input") {
        Ok(value) => value,
        Err(code) => return Some(code),
    };
    execute(&root, command)
}

fn evaluator_available() -> bool {
    cfg!(any(
        all(
            any(target_os = "linux", target_os = "macos"),
            feature = "unix-mcp-target-propose-proof"
        ),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-mcp-target-propose-proof"
        )
    ))
}

#[cfg(any(
    all(
        any(target_os = "linux", target_os = "macos"),
        feature = "unix-mcp-target-propose-proof"
    ),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-target-propose-proof"
    )
))]
fn execute(root: &Path, command: Value) -> Option<i32> {
    use crate::mcp_dispatch::target_propose::{CliOutcome, propose_cli};
    match propose_cli(root, command) {
        CliOutcome::Proposed(text) => {
            println!("{text}");
            Some(0)
        }
        CliOutcome::Error { code, message } => Some(control_error(code, message, None, 1)),
        CliOutcome::Unsupported => None,
    }
}

#[cfg(not(any(
    all(
        any(target_os = "linux", target_os = "macos"),
        feature = "unix-mcp-target-propose-proof"
    ),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-target-propose-proof"
    )
)))]
fn execute(root: &Path, command: Value) -> Option<i32> {
    let _ = (root, command, control_error);
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_source_state_flags_match_ts_cli_contract() {
        assert_eq!(
            FORBIDDEN_SOURCE_STATE_FLAGS,
            &["base", "head", "base-ref", "head-ref", "baseRef", "headRef"]
        );
    }

    #[test]
    fn read_target_proposal_rejects_non_object_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let arr = dir.path().join("arr.json");
        std::fs::write(&arr, "[]").unwrap();
        assert_eq!(
            read_json_object(&arr, "target proposal input").unwrap_err(),
            1
        );

        let missing = dir.path().join("missing.json");
        assert_eq!(
            read_json_object(&missing, "target proposal input").unwrap_err(),
            1
        );
    }
}
