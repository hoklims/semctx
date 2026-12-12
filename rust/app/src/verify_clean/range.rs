use super::{Binding, Format, Outcome, VerificationInputs, render_github, render_text};
use crate::index_read;
use semctx_co_change::{GitCapture, historical_co_changes};
use semctx_git_observation::{git_object_output, require_no_replacement_refs};
use semctx_verify_diff::{compute_legacy_additive_range, legacy_changed_files};
use serde_json::{Value, json};
use std::io;
use std::path::Path;
use std::process::Output;

const MAX_GIT_OUTPUT: usize = 256 * 1024 * 1024;

#[derive(PartialEq, Eq)]
pub(crate) struct RangeInputs {
    base: String,
    pub(crate) head: String,
    pub(crate) merge_base: String,
    pub(crate) diff: Vec<u8>,
}

pub(crate) struct RangeAnchors {
    base: String,
    pub(crate) head: String,
    pub(crate) merge_base: String,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) code: &'static str,
    pub(crate) message: String,
    details: Value,
}

impl Refusal {
    pub(crate) fn names_reference(&self) -> bool {
        self.details.get("base").is_some() || self.details.get("head").is_some()
    }

    pub(crate) fn outcome(self) -> Outcome {
        let color = index_read::color_enabled();
        let label = index_read::paint("ERROR", 31, color);
        Outcome::Report {
            stdout: index_read::paint(&format!("{:#}", self.details), 2, color),
            stderr: Some(format!("{label} [{}] {}", self.code, self.message)),
            recorded_line: None,
            exit: 1,
        }
    }
}

pub(super) fn verify(
    root: &Path,
    base: &str,
    head: &str,
    format: Format,
    fail_on: &str,
    record: bool,
    output_path: Option<&Path>,
) -> Option<Outcome> {
    if record {
        return Some(Refusal {
            code: "INVALID_TASK_INPUT",
            message: "--record is only valid for the current working tree; range, staged, and file inputs cannot authorize it".to_owned(),
            details: json!({"sourceKind":"range"}),
        }.outcome());
    }
    #[cfg(not(all(unix, feature = "native-only")))]
    if output_path.is_some() {
        return None;
    }
    #[cfg(all(unix, feature = "native-only"))]
    let output = match output_path {
        Some(path)
            if matches!(format, Format::Json)
                && ((full_commit_id(base) && (head == "HEAD" || full_commit_id(head)))
                    || (base == "main"
                        && head == "HEAD"
                        && !super::output::is_reserved_path(root, path))) =>
        {
            Some(super::output::Destination::observe(root, path)?)
        }
        Some(_) => return None,
        None => None,
    };
    require_local_history(root)?;
    let before = VerificationInputs::observe(root)?;
    #[cfg(all(unix, feature = "native-only"))]
    if output.is_some() && !super::output::ordinary_clean_sql(&before) {
        return None;
    }
    let Binding::Current(seal) = &before.binding else {
        return None;
    };
    if !before.git.1.is_empty() || !before.capture["trackedPatch"].as_array()?.is_empty() {
        return None;
    }

    let range = match observe(root, base, head)? {
        Ok(range) => range,
        Err(refusal) => return Some(refusal.outcome()),
    };
    #[cfg(all(unix, feature = "native-only"))]
    if output.is_some()
        && ((base == "main" && !local_main_matches(root, &range.base))
            || (base != "main" && range.base != base)
            || (head != "HEAD" && range.head != head))
    {
        return None;
    }
    if before.git.0["headCommit"] != range.head
        || seal["indexedHeadCommit"] != range.head
        || seal["headAtCapture"] != range.head
    {
        return None;
    }
    let files = legacy_changed_files(&range.diff).ok()?;
    if files.iter().any(|path| {
        !path.ends_with(".sql")
            || !before.capture["files"]
                .as_array()
                .is_some_and(|files| files.iter().any(|file| file["relPath"] == *path))
    }) {
        return None;
    }

    let co_changes = co_changes(root, &files, &range.head)?;
    let computation = compute_legacy_additive_range(
        &range.diff,
        &before.rows,
        &before.capture["config"],
        &co_changes,
    )
    .ok()?;
    require_local_history(root)?;
    if before != VerificationInputs::observe(root)? || observe(root, base, head)?.ok()? != range {
        return None;
    }

    let mut report = computation.report;
    report["base"] = json!(base);
    report["head"] = json!(head);
    report["mergeBase"] = json!(range.merge_base);
    report["range"] = json!(format!(
        "{}..{}",
        &range.merge_base[..12],
        &range.head[..12]
    ));
    let verdict = report["verdict"].as_str()?;
    let failed =
        (verdict == "BLOCK" && fail_on != "none") || (verdict == "WARN" && fail_on == "warn");
    let (stdout, stderr) = match format {
        Format::Json => (serde_json::to_string_pretty(&report).ok()?, None),
        Format::Github => (render_github(&report)?, None),
        Format::Text => render_text(
            &report,
            computation.impacted_nodes,
            index_read::color_enabled(),
        )?,
    };
    let exit = if failed { 3 } else { 0 };
    #[cfg(all(unix, feature = "native-only"))]
    if let Some(output) = output {
        return output.publish(&before, stdout, exit, |root| {
            require_local_history(root).is_some()
                && observe(root, &range.base, &range.head)
                    .and_then(Result::ok)
                    .as_ref()
                    == Some(&range)
                && self::co_changes(root, &files, &range.head).as_ref() == Some(&co_changes)
                && require_local_history(root).is_some()
                && (base != "main" || local_main_matches(root, &range.base))
        });
    }
    Some(Outcome::Report {
        stdout,
        stderr,
        recorded_line: None,
        exit,
    })
}

#[cfg(all(unix, feature = "native-only"))]
fn local_main_matches(root: &Path, expected: &str) -> bool {
    ["refs/heads/main", "main"].into_iter().all(|reference| {
        resolve(root, reference, "base")
            .and_then(Result::ok)
            .as_deref()
            == Some(expected)
    })
}

#[cfg(all(unix, feature = "native-only"))]
fn full_commit_id(reference: &str) -> bool {
    matches!(reference.len(), 40 | 64)
        && reference
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn co_changes(
    root: &Path,
    files: &[String],
    head: &str,
) -> Option<Vec<semctx_co_change::CoChange>> {
    historical_co_changes(files, head, || -> io::Result<GitCapture> {
        let output = git(
            root,
            &[
                "log",
                "--no-merges",
                "--name-status",
                "--find-renames",
                "--format=%x1e",
                "-n",
                "400",
                head,
                "--",
            ],
        )?;
        Ok(GitCapture {
            success: output.status.success() && output.stderr.is_empty(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    })
    .ok()
}

pub(crate) fn require_local_history(root: &Path) -> Option<()> {
    require_no_replacement_refs(root).ok()?;
    let shallow = git(root, &["rev-parse", "--is-shallow-repository"]).ok()?;
    if !shallow.status.success()
        || !shallow.stderr.is_empty()
        || !matches!(shallow.stdout.as_slice(), b"false\n" | b"false\r\n")
    {
        return None;
    }
    let graft_path = git(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/grafts",
        ],
    )
    .ok()?;
    if !graft_path.status.success() || !graft_path.stderr.is_empty() {
        return None;
    }
    let path_bytes = graft_path.stdout.strip_suffix(b"\n")?;
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        Path::new(std::ffi::OsStr::from_bytes(path_bytes))
    };
    #[cfg(not(unix))]
    let path = Path::new(std::str::from_utf8(path_bytes).ok()?.trim_end_matches('\r'));
    if !path.is_absolute()
        || !matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == io::ErrorKind::NotFound)
    {
        return None;
    }
    let config = git(
        root,
        &[
            "config",
            "--name-only",
            "--get-regexp",
            r"^(extensions[.]partialclone|remote[.].*[.]promisor)$",
        ],
    )
    .ok()?;
    (config.status.code() == Some(1) && config.stdout.is_empty() && config.stderr.is_empty())
        .then_some(())
}

fn git(root: &Path, args: &[&str]) -> io::Result<Output> {
    let args: Vec<_> = ["-c", "core.fsmonitor=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    git_object_output(root, &args, MAX_GIT_OUTPUT)
}

pub(crate) fn observe(root: &Path, base: &str, head: &str) -> Option<Result<RangeInputs, Refusal>> {
    let RangeAnchors {
        base: base_oid,
        head: head_oid,
        merge_base,
    } = match resolve_anchors(root, base, head)? {
        Ok(anchors) => anchors,
        Err(refusal) => return Some(Err(refusal)),
    };
    let patch = diff_between(root, &merge_base, &head_oid)?;
    Some(Ok(RangeInputs {
        base: base_oid,
        head: head_oid,
        merge_base,
        diff: patch,
    }))
}

pub(crate) fn observe_impact(
    root: &Path,
    base: &str,
    head: &str,
) -> Option<Result<RangeInputs, Refusal>> {
    observe(root, base, head).or_else(|| {
        for (role, reference) in [("base", base), ("head", head)] {
            match resolve(root, reference, role) {
                Some(Ok(_)) => continue,
                Some(Err(_)) => return None,
                None => {
                    let oid = read_oid(
                        git(
                            root,
                            &[
                                "rev-parse",
                                "--verify",
                                "--quiet",
                                "--end-of-options",
                                reference,
                            ],
                        )
                        .ok()?,
                    )?;
                    let kind = git(root, &["cat-file", "-t", &oid]).ok()?;
                    if kind.status.success() && kind.stderr.is_empty() && kind.stdout == b"tree\n" {
                        return Some(Err(missing_reference(reference, role)));
                    }
                    return None;
                }
            }
        }
        None
    })
}

pub(super) fn diff_between(root: &Path, older: &str, current: &str) -> Option<Vec<u8>> {
    let patch = git(
        root,
        &[
            "diff",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            older,
            current,
            "--",
        ],
    )
    .ok()?;
    if !patch.status.success() || !patch.stderr.is_empty() {
        return None;
    }
    Some(patch.stdout)
}

pub(crate) fn resolve_anchors(
    root: &Path,
    base: &str,
    head: &str,
) -> Option<Result<RangeAnchors, Refusal>> {
    for (role, reference) in [("head", head), ("base", base)] {
        if reference.starts_with('-') {
            return Some(Err(Refusal {
                code: "GIT_ERROR",
                message: format!(
                    "invalid {role} ref \"{reference}\": refs must not start with \"-\""
                ),
                details: json!({role: reference}),
            }));
        }
    }

    let base_oid = match resolve(root, base, "base")? {
        Ok(oid) => oid,
        Err(refusal) => return Some(Err(refusal)),
    };
    let head_oid = match resolve(root, head, "head")? {
        Ok(oid) => oid,
        Err(refusal) => return Some(Err(refusal)),
    };
    let merged = git(root, &["merge-base", "--", &base_oid, &head_oid]).ok()?;
    if !merged.status.success() || merged.stdout.is_empty() {
        return Some(Err(Refusal {
            code: "GIT_ERROR",
            message: format!("could not compute a merge-base between \"{base}\" and \"{head}\""),
            details: json!({"stderr":std::str::from_utf8(&merged.stderr).ok()?.trim()}),
        }));
    }
    let merge_base = read_oid(merged)?;
    Some(Ok(RangeAnchors {
        base: base_oid,
        head: head_oid,
        merge_base,
    }))
}

pub(crate) fn resolve(root: &Path, reference: &str, role: &str) -> Option<Result<String, Refusal>> {
    let resolved = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )
    .ok()?;
    if resolved.status.success() {
        return Some(Ok(read_oid(resolved)?));
    }
    if !resolved.stderr.is_empty() {
        return None;
    }
    Some(Err(missing_reference(reference, role)))
}

fn missing_reference(reference: &str, role: &str) -> Refusal {
    let (code, message) = if role == "base" {
        (
            "GIT_BASE_UNAVAILABLE",
            format!(
                "base ref \"{reference}\" is not available locally. In CI, check out with full history (fetch-depth: 0); semctx never fetches implicitly."
            ),
        )
    } else {
        (
            "GIT_ERROR",
            format!("head ref \"{reference}\" does not exist locally."),
        )
    };
    Refusal {
        code,
        message,
        details: json!({role: reference}),
    }
}

fn read_oid(output: Output) -> Option<String> {
    let text = std::str::from_utf8(&output.stdout).ok()?.trim();
    if output.status.success()
        && output.stderr.is_empty()
        && matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Some(text.to_owned());
    }
    None
}
