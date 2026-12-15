use super::super::{Failure, coded};
use crate::verify_clean::range::{require_local_history, resolve, resolve_anchors};
use semctx_cli_args::{FlagValue, ParsedArgs};
use semctx_git_observation::git_output;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_DIFF_BYTES: usize = 64 * 1024 * 1024;
const ALLOWED_FLAGS: &[&str] = &[
    "root",
    "base",
    "head",
    "staged",
    "from-file",
    "format",
    "json",
    "fail-on",
    "strict",
    "record",
    "output",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Provenance {
    Proven,
    Absent,
    Unproven,
}

pub(super) enum SourceSpec {
    WorkingTree,
    Staged,
    Range { base: String, head: String },
    FromFile { path: PathBuf, head: Option<String> },
    Provided { diff: String },
}

pub(super) struct ResolvedSource {
    pub(super) base: Option<String>,
    pub(super) head: String,
    pub(super) merge_base: Option<String>,
    pub(super) range: Option<String>,
    pub(super) diff: Vec<u8>,
    pub(super) label: String,
    pub(super) provenance: Provenance,
    pub(super) resolved_head_sha: Option<String>,
    pub(super) co_change_head: Option<String>,
}

pub(super) fn parse_cli_source(args: &ParsedArgs<'_>) -> Result<SourceSpec, Failure> {
    if !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, value)| {
            !ALLOWED_FLAGS.contains(name)
                || match *name {
                    "staged" | "json" | "strict" | "record" => *value != FlagValue::Present,
                    _ => args.flag_string(name).is_none(),
                }
        })
    {
        return Err(coded("INVALID_TASK_INPUT", "invalid verify diff flags"));
    }

    let base = non_empty_opt(args.flag_string("base"))?;
    let head = non_empty_opt(args.flag_string("head"))?;
    let from_file = non_empty_opt(args.flag_string("from-file"))?;
    let staged = args.flag_bool("staged");

    let sources =
        usize::from(base.is_some()) + usize::from(staged) + usize::from(from_file.is_some());
    if sources > 1 {
        return Err(coded(
            "INVALID_TASK_INPUT",
            "--base, --staged, and --from-file are mutually exclusive",
        ));
    }

    if let Some(base) = base {
        let head = head.unwrap_or("HEAD").to_owned();
        validate_ref_token("base", base)?;
        validate_ref_token("head", &head)?;
        return Ok(SourceSpec::Range {
            base: base.to_owned(),
            head,
        });
    }
    if let Some(path) = from_file {
        if let Some(head) = head {
            validate_ref_token("head", head)?;
        }
        return Ok(SourceSpec::FromFile {
            path: PathBuf::from(path),
            head: head.map(str::to_owned),
        });
    }
    if let Some(head) = head {
        validate_ref_token("head", head)?;
    }
    if staged {
        Ok(SourceSpec::Staged)
    } else {
        Ok(SourceSpec::WorkingTree)
    }
}

pub(super) fn resolve_source(root: &Path, spec: SourceSpec) -> Result<ResolvedSource, Failure> {
    match spec {
        SourceSpec::WorkingTree => resolve_git_diff(root, false),
        SourceSpec::Staged => resolve_git_diff(root, true),
        SourceSpec::Range { base, head } => resolve_range(root, &base, &head),
        SourceSpec::FromFile { path, head } => resolve_file(root, &path, head),
        SourceSpec::Provided { diff } => Ok(resolve_provided(root, diff)),
    }
}

fn non_empty_opt(value: Option<&str>) -> Result<Option<&str>, Failure> {
    match value {
        Some("") => Err(coded("INVALID_TASK_INPUT", "flag value cannot be empty")),
        other => Ok(other),
    }
}

fn validate_ref_token(role: &str, value: &str) -> Result<(), Failure> {
    if value.is_empty()
        || value.starts_with('-')
        || value.contains('\0')
        || value.bytes().any(|b| b.is_ascii_control())
    {
        return Err(coded(
            "INVALID_TASK_INPUT",
            format!("invalid {role} Git ref: {value}"),
        ));
    }
    Ok(())
}

fn resolve_head(root: &Path) -> Result<String, Failure> {
    match resolve(root, "HEAD", "head") {
        Some(Ok(sha)) => Ok(sha),
        Some(Err(refusal)) => Err(coded("GIT_ERROR", refusal.message)),
        None => Err(coded("GIT_ERROR", "failed to resolve HEAD commit")),
    }
}

fn run_git_diff(root: &Path, args: &[&str]) -> Result<Vec<u8>, Failure> {
    let args: Vec<_> = ["-c", "diff.autoRefreshIndex=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let output =
        git_output(root, &args, MAX_DIFF_BYTES).map_err(|error| coded("GIT_ERROR", error))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            "git diff failed".to_owned()
        } else {
            stderr
        };
        return Err(coded("GIT_ERROR", detail));
    }
    Ok(output.stdout)
}

fn resolve_git_diff(root: &Path, staged: bool) -> Result<ResolvedSource, Failure> {
    let head_sha = resolve_head(root)?;
    let args: Vec<&str> = if staged {
        vec![
            "diff",
            "--staged",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &head_sha,
            "--",
        ]
    } else {
        vec![
            "diff",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &head_sha,
            "--",
        ]
    };
    let diff = run_git_diff(root, &args)?;
    let label = if staged {
        "staged changes"
    } else {
        "working tree"
    };
    Ok(ResolvedSource {
        base: None,
        head: "HEAD".to_owned(),
        merge_base: None,
        range: None,
        diff,
        label: label.to_owned(),
        provenance: Provenance::Proven,
        resolved_head_sha: Some(head_sha.clone()),
        co_change_head: Some(head_sha),
    })
}

fn resolve_range(root: &Path, base: &str, head: &str) -> Result<ResolvedSource, Failure> {
    if require_local_history(root).is_none() {
        return Err(coded(
            "GIT_BASE_UNAVAILABLE",
            "local Git history is unavailable for range verification",
        ));
    }
    let anchors = match resolve_anchors(root, base, head) {
        Some(Ok(anchors)) => anchors,
        Some(Err(refusal)) => return Err(coded(refusal.code, refusal.message)),
        None => {
            return Err(coded(
                "GIT_ERROR",
                "failed to resolve merge-base and head anchors",
            ));
        }
    };
    let diff = run_git_diff(
        root,
        &[
            "diff",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &anchors.merge_base,
            &anchors.head,
            "--",
        ],
    )?;
    let merge_short = &anchors.merge_base[..anchors.merge_base.len().min(12)];
    let head_short = &anchors.head[..anchors.head.len().min(12)];
    let range_label = format!("{merge_short}..{head_short}");
    Ok(ResolvedSource {
        base: Some(base.to_owned()),
        head: head.to_owned(),
        merge_base: Some(anchors.merge_base),
        range: Some(range_label.clone()),
        diff,
        label: range_label,
        provenance: Provenance::Proven,
        resolved_head_sha: Some(anchors.head.clone()),
        co_change_head: Some(anchors.head),
    })
}

fn resolve_file(
    root: &Path,
    requested: &Path,
    head: Option<String>,
) -> Result<ResolvedSource, Failure> {
    let candidate = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| coded("INVALID_TASK_INPUT", error))?
            .join(requested)
    };
    let meta = fs::metadata(&candidate).map_err(|error| {
        coded(
            "INVALID_TASK_INPUT",
            format!("cannot read diff file: {error}"),
        )
    })?;
    if !meta.is_file() || meta.len() > MAX_DIFF_BYTES as u64 {
        return Err(coded(
            "INVALID_TASK_INPUT",
            "diff file must be an accessible regular file within size limits",
        ));
    }
    let mut file = fs::File::open(&candidate).map_err(|error| {
        coded(
            "INVALID_TASK_INPUT",
            format!("cannot open diff file: {error}"),
        )
    })?;
    let mut diff = Vec::new();
    (&mut file)
        .take(MAX_DIFF_BYTES as u64 + 1)
        .read_to_end(&mut diff)
        .map_err(|error| {
            coded(
                "INVALID_TASK_INPUT",
                format!("cannot read diff file: {error}"),
            )
        })?;
    if diff.len() > MAX_DIFF_BYTES {
        return Err(coded("INVALID_TASK_INPUT", "diff file exceeds size limit"));
    }
    let provenance = if head.is_some() {
        Provenance::Unproven
    } else {
        Provenance::Absent
    };
    Ok(ResolvedSource {
        base: None,
        head: head.unwrap_or_else(|| "(from-file)".to_owned()),
        merge_base: None,
        range: None,
        diff,
        label: "from-file".to_owned(),
        provenance,
        resolved_head_sha: None,
        co_change_head: resolve_head(root).ok(),
    })
}

fn resolve_provided(root: &Path, diff: String) -> ResolvedSource {
    ResolvedSource {
        base: None,
        head: "(provided)".to_owned(),
        merge_base: None,
        range: None,
        diff: diff.into_bytes(),
        label: "provided diff".to_owned(),
        provenance: Provenance::Absent,
        resolved_head_sha: None,
        co_change_head: resolve_head(root).ok(),
    }
}
