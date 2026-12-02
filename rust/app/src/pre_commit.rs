use crate::{index_record::Baseline, verify_clean};
use semctx_git_observation::git_output;
use semctx_verification_state_native::{capture_pre_commit_git_state, capture_staged_git_state};
use serde_json::Value;
use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Component, Path, PathBuf};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = semctx_cli_args::parse_args(&tokens);
    if !parsed
        .positionals()
        .starts_with(&["verify", "hook", "pre-commit"])
        || parsed.flag_bool("help")
    {
        return None;
    }
    let displayed_root = match parsed.flag_string("root").filter(|root| !root.is_empty()) {
        Some(root) => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
    };
    let root = displayed_root.as_path();
    if !uses_default_index(root) {
        return refusal("cannot establish the effective Git index");
    }
    if root.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let root = root.canonicalize().ok()?;
    match ordinary_index_entries(&root) {
        Some(true) => (),
        Some(false) => {
            return refusal(
                "intent-to-add, assume-unchanged or skip-worktree entries are outside the supported index scope",
            );
        }
        None => return None,
    }
    if parsed.positionals().len() != 3
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let Some(before) = capture_pre_commit_git_state(&root).ok()? else {
        return refusal(
            "[PARTIAL_INDEX] the index does not materialize the working tree, so the commit would record content the proof does not cover; stage the complete state (or drop the unstaged edits) and retry",
        );
    };
    if before["indexStateHash"] != before["repositoryStateHash"] {
        return None;
    }
    let baseline = Baseline::capture(&root)?;
    let reason = match &baseline {
        Baseline::Absent => "NO_PROOF",
        Baseline::Existing(prior) => {
            let state: Value = serde_json::from_slice(prior.bytes()).ok()?;
            if before["contentStateHash"] != state["contentStateHash"]
                || before["repositoryStateHash"] != state["repositoryStateHash"]
            {
                return None;
            }
            let verdict = state["verdict"].as_str()?;
            match verdict {
                "PASS" | "WARN" => {
                    let color = if verdict == "PASS" { 32 } else { 33 };
                    if capture_staged_git_state(&root).ok()? != before
                        || !baseline.still_matches(&root)
                        || ordinary_index_entries(&root) != Some(true)
                    {
                        return None;
                    }
                    let recorded_at = state["recordedAt"].as_str()?;
                    println!(
                        "{} pre-commit: recorded verification is current ({}, recorded {recorded_at}); no analysis run",
                        paint("OK", 32),
                        paint(verdict, color)
                    );
                    return Some(0);
                }
                "BLOCK" => "PROOF_BLOCK",
                _ => return None,
            }
        }
    };
    if before["headTreeHash"] != before["indexStateHash"] {
        return None;
    }
    let prepared =
        verify_clean::prepare_pre_commit_record(&root, &displayed_root, &before, reason)?;
    if capture_staged_git_state(&root).ok()? != before
        || !baseline.still_matches(&root)
        || ordinary_index_entries(&root) != Some(true)
    {
        return None;
    }
    Some(prepared.publish(&root, &baseline)?.write())
}

fn refusal(message: &str) -> Option<i32> {
    eprintln!("{} pre-commit: {message}", paint("ERROR", 31));
    Some(1)
}

fn paint(text: &str, code: u8) -> String {
    if io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn uses_default_index(root: &Path) -> bool {
    if std::env::vars_os().any(|(name, _)| {
        let name = name.to_string_lossy().to_ascii_uppercase();
        (name == "GIT" || name.starts_with("GIT_"))
            && !matches!(
                name.as_str(),
                "GIT_INDEX_FILE"
                    | "GIT_AUTHOR_DATE"
                    | "GIT_AUTHOR_EMAIL"
                    | "GIT_AUTHOR_NAME"
                    | "GIT_COMMITTER_DATE"
                    | "GIT_COMMITTER_EMAIL"
                    | "GIT_COMMITTER_NAME"
                    | "GIT_EDITOR"
                    | "GIT_EXEC_PATH"
                    | "GIT_PAGER"
                    | "GIT_PREFIX"
            )
    }) {
        return false;
    }
    let Some(index_from_git) = std::env::var_os("GIT_INDEX_FILE") else {
        return true;
    };
    let Ok(default) = git_output(
        root,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        16 * 1024,
    ) else {
        return false;
    };
    if !default.status.success() || !default.stderr.is_empty() {
        return false;
    }
    let Ok(default) = std::str::from_utf8(&default.stdout) else {
        return false;
    };
    let default = Path::new(default.trim_end_matches(['\r', '\n']));
    let Ok(supplied) = std::path::absolute(index_from_git) else {
        return false;
    };
    default.is_absolute()
        && supplied.file_name() == default.file_name()
        && fs::symlink_metadata(&supplied).is_ok_and(|entry| entry.is_file())
        && fs::symlink_metadata(default).is_ok_and(|entry| entry.is_file())
        && supplied
            .parent()
            .and_then(|path| path.canonicalize().ok())
            .zip(default.parent().and_then(|path| path.canonicalize().ok()))
            .is_some_and(|(supplied, default)| supplied == default)
}

fn ordinary_index_entries(root: &Path) -> Option<bool> {
    let capture = |args: &[&str]| {
        let output = git_output(root, args, 256 * 1024 * 1024).ok()?;
        (output.status.success() && output.stderr.is_empty()).then_some(output.stdout)
    };
    let flags = capture(&["ls-files", "-v", "-z", "--", "."])?;
    if flags
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .any(|record| !record.starts_with(b"H "))
    {
        return Some(false);
    }
    let diff = |ita_flag| {
        capture(&[
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            ita_flag,
            "HEAD",
            "--",
            ".",
        ])
    };
    Some(diff("--ita-visible-in-index")? == diff("--ita-invisible-in-index")?)
}
