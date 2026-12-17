use crate::{index_record::Baseline, index_repository, verify_clean};
use semctx_git_observation::git_output;
use semctx_verification_state_native::{capture_pre_commit_git_state, capture_staged_git_state};
use serde_json::Value;
use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};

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
    let root = semctx_index_publication::canonical_repository_path(root).ok()?;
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
        return refusal(
            "[PARTIAL_INDEX] the index does not materialize the working tree, so the commit would record content the proof does not cover; stage the complete state (or drop the unstaged edits) and retry",
        );
    }
    let baseline = Baseline::capture_replaceable(&root).or_else(|| Baseline::capture(&root));
    let reason = match &baseline {
        None => "PROOF_UNREADABLE",
        Some(Baseline::Absent) => "NO_PROOF",
        Some(Baseline::Existing(prior)) => match serde_json::from_slice::<Value>(prior.bytes()) {
            Err(_) => "PROOF_UNREADABLE",
            Ok(state) => {
                let content_hash = state["contentStateHash"].as_str();
                let repo_hash = state["repositoryStateHash"].as_str();
                let verdict = state["verdict"].as_str();
                let recorded_at = state["recordedAt"].as_str();
                if content_hash.is_none()
                    || repo_hash.is_none()
                    || verdict.is_none()
                    || recorded_at.is_none()
                {
                    "PROOF_UNREADABLE"
                } else if before["contentStateHash"] != state["contentStateHash"]
                    || before["repositoryStateHash"] != state["repositoryStateHash"]
                {
                    "PROOF_STALE"
                } else {
                    match verdict.unwrap_or("") {
                        "PASS" | "WARN" => {
                            let verdict = verdict.unwrap_or("PASS");
                            let color = if verdict == "PASS" { 32 } else { 33 };
                            if capture_staged_git_state(&root).ok()? != before
                                || baseline
                                    .as_ref()
                                    .is_none_or(|base| !base.still_matches(&root))
                                || ordinary_index_entries(&root) != Some(true)
                            {
                                return refusal(
                                    "working tree or verification state changed during pre-commit check",
                                );
                            }
                            let recorded_at = recorded_at.unwrap_or("");
                            println!(
                                "{} pre-commit: recorded verification is current ({}, recorded {recorded_at}); no analysis run",
                                paint("OK", 32),
                                paint(verdict, color)
                            );
                            return Some(0);
                        }
                        "BLOCK" => "PROOF_BLOCK",
                        _ => "PROOF_UNREADABLE",
                    }
                }
            }
        },
    };
    // Preserve exact clean-tree SQL witness path when applicable.
    if before["headTreeHash"] == before["indexStateHash"]
        && let Some(ref baseline) = baseline
        && let Some(prepared) =
            verify_clean::prepare_pre_commit_record(&root, &displayed_root, &before, reason)
        && capture_staged_git_state(&root).ok()? == before
        && baseline.still_matches(&root)
        && ordinary_index_entries(&root) == Some(true)
        && let Some(published) = prepared.publish(&root, baseline)
    {
        return Some(published.write());
    }
    if !index_repository::has_extractor() {
        return None;
    }
    match index_repository::verify::run_pre_commit_record(&root, reason) {
        Ok(code) => Some(code),
        Err(error) => {
            eprintln!("{} pre-commit: {error}", paint("ERROR", 31));
            Some(1)
        }
    }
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
            && !name.starts_with("GIT_CONFIG_KEY_")
            && !name.starts_with("GIT_CONFIG_VALUE_")
            && !matches!(
                name.as_str(),
                "GIT_INDEX_FILE"
                    | "GIT_AUTHOR_DATE"
                    | "GIT_AUTHOR_EMAIL"
                    | "GIT_AUTHOR_NAME"
                    | "GIT_COMMITTER_DATE"
                    | "GIT_COMMITTER_EMAIL"
                    | "GIT_COMMITTER_NAME"
                    | "GIT_COMMON_DIR"
                    | "GIT_CONFIG_COUNT"
                    | "GIT_CONFIG_PARAMETERS"
                    | "GIT_DIR"
                    | "GIT_EDITOR"
                    | "GIT_EXEC_PATH"
                    | "GIT_OBJECT_DIRECTORY"
                    | "GIT_OPTIONAL_LOCKS"
                    | "GIT_PAGER"
                    | "GIT_PREFIX"
                    | "GIT_SSH_COMMAND"
                    | "GIT_TERMINAL_PROMPT"
                    | "GIT_WORK_TREE"
                    | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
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
