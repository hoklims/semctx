use serde::{Deserialize, Serialize};
use std::io;

mod git_evidence;
#[cfg(windows)]
pub use git_evidence::observe_untracked_record_refusal;
#[cfg(unix)]
pub use git_evidence::{CleanDocLinks, capture_clean_doc_links, observe_untracked_record_refusal};
pub use git_evidence::{
    capture_clean_git_inputs, capture_clean_git_state, capture_commit_tree_hash,
    capture_dirty_git_observation, capture_dirty_git_state, capture_mixed_git_observation,
    capture_pre_commit_git_state, capture_recordable_git_observation,
    capture_recordable_verification_git_state, capture_restored_worktree_git_observation,
    capture_staged_git_observation, capture_staged_git_state, capture_verification_git_state,
    check_recordable_git_inputs, is_recordable_git_refusal, stderr_is_only_crlf_conversion_warning,
};

#[cfg(unix)]
mod replace;
#[cfg(unix)]
pub use replace::{
    PriorBaseline, capture_baseline, capture_replaceable_baseline, replace_baseline,
    replace_baseline_if,
};

#[cfg(windows)]
mod windows_publication;
#[cfg(windows)]
pub use windows_publication::{publish_first, publish_first_if};

#[cfg(windows)]
mod windows_replace;
#[cfg(windows)]
pub use windows_replace::{
    PriorBaseline, capture_baseline, capture_replaceable_baseline, replace_baseline,
    replace_baseline_if,
};

#[cfg(any(unix, windows))]
const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

#[cfg(any(unix, windows))]
fn validate_baseline(bytes: &[u8]) -> io::Result<()> {
    let state: serde_json::Value = serde_json::from_slice(bytes)?;
    let head_valid = state["headCommit"]
        .as_str()
        .is_some_and(|head| (40..=64).contains(&head.len()) && is_hex(head));
    let digests_valid = [
        "analyzedSourceHash",
        "workingStateHash",
        "contentStateHash",
        "repositoryStateHash",
        "indexStateHash",
        "headTreeHash",
    ]
    .into_iter()
    .all(|key| {
        state[key]
            .as_str()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .is_some_and(|hex| hex.len() == 64 && is_hex(hex))
    });
    let clock_valid = state["recordedAt"].as_str().is_some_and(|timestamp| {
        timestamp.len() == 24 && time::PrimitiveDateTime::parse(timestamp, ISO_MILLISECONDS).is_ok()
    });
    if state["version"].as_f64() != Some(3.0)
        || !head_valid
        || !digests_valid
        || !matches!(state["verdict"].as_str(), Some("PASS" | "WARN" | "BLOCK"))
        || !clock_valid
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a compatible v3 verification baseline",
        ));
    }
    Ok(())
}

#[cfg(any(unix, windows))]
pub(crate) fn validate_replaceable_baseline(bytes: &[u8]) -> io::Result<()> {
    let state: serde_json::Value = serde_json::from_slice(bytes)?;
    let has_sha = |value: &serde_json::Value| {
        value
            .as_str()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .is_some_and(|hex| hex.len() == 64 && is_hex(hex))
    };
    let head_valid = state["headCommit"]
        .as_str()
        .is_some_and(|head| (40..=64).contains(&head.len()) && is_hex(head));
    let clock_valid = state["recordedAt"].as_str().is_some_and(|timestamp| {
        time::OffsetDateTime::parse(timestamp, &time::format_description::well_known::Rfc3339)
            .is_ok()
    });
    if !matches!(state["verdict"].as_str(), Some("PASS" | "WARN" | "BLOCK")) || !clock_valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a compatible verification baseline",
        ));
    }
    match state["version"].as_f64() {
        Some(1.0) if has_sha(&state["diffHash"]) => Ok(()),
        Some(2.0) if head_valid && has_sha(&state["workingStateHash"]) => Ok(()),
        Some(3.0) => validate_baseline(bytes),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a compatible verification baseline",
        )),
    }
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GitEvidence {
    head_commit: String,
    analyzed_source_hash: String,
    working_state_hash: String,
    content_state_hash: String,
    repository_state_hash: String,
    index_state_hash: String,
    head_tree_hash: String,
}

#[derive(Deserialize, Serialize)]
enum Verdict {
    #[serde(rename = "PASS")]
    Pass,
    #[serde(rename = "WARN")]
    Warn,
    #[serde(rename = "BLOCK")]
    Block,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VerifiedIndex {
    before: GitEvidence,
    after: GitEvidence,
    analyzed_source_hash: String,
    verdict: Verdict,
    recorded_at: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VerificationState {
    version: u8,
    #[serde(flatten)]
    git: GitEvidence,
    verdict: Verdict,
    recorded_at: String,
}

fn is_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn verified_state(input: &str) -> io::Result<VerificationState> {
    let VerifiedIndex {
        before,
        after,
        analyzed_source_hash,
        verdict,
        recorded_at,
    } = serde_json::from_str(input)?;
    if before != after || before.analyzed_source_hash != analyzed_source_hash {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "repository state changed while verification was running",
        ));
    }
    let digests = [
        &before.analyzed_source_hash,
        &before.working_state_hash,
        &before.content_state_hash,
        &before.repository_state_hash,
        &before.index_state_hash,
        &before.head_tree_hash,
    ];
    if !matches!(before.head_commit.len(), 40 | 64)
        || !is_hex(&before.head_commit)
        || !digests.iter().all(|digest| {
            digest
                .strip_prefix("sha256:")
                .is_some_and(|hex| hex.len() == 64 && is_hex(hex))
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid verification digests",
        ));
    }
    Ok(VerificationState {
        version: 3,
        git: before,
        verdict,
        recorded_at,
    })
}

pub fn verification_state_bytes(input: &str) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(&verified_state(input)?)?;
    bytes.push(b'\n');
    Ok(bytes)
}

#[cfg(unix)]
pub fn publish_first(root: &std::path::Path, input: &str) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::os::fd::AsFd;

    let bytes = verification_state_bytes(input)?;
    let directory = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let root = open(root, directory, Mode::empty())?;
    let workspace = openat(&root, ".semctx", directory, Mode::empty())?;
    publish_first_bytes_in_workspace(workspace.as_fd(), &bytes, |_| Ok(()))?.cleanup
}

#[cfg(unix)]
pub fn publish_first_in_workspace(
    workspace: std::os::fd::BorrowedFd<'_>,
    input: &str,
) -> io::Result<()> {
    publish_first_in_workspace_if(workspace, input, || Ok(()))
}

#[cfg(unix)]
pub fn publish_first_in_workspace_if(
    workspace: std::os::fd::BorrowedFd<'_>,
    input: &str,
    validate: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    publish_first_in_workspace_with_stage_if(workspace, input, |_| validate())
}

#[cfg(unix)]
pub fn publish_first_in_workspace_with_stage_if(
    workspace: std::os::fd::BorrowedFd<'_>,
    input: &str,
    validate: impl FnOnce(&std::ffi::OsStr) -> io::Result<()>,
) -> io::Result<()> {
    let bytes = verification_state_bytes(input)?;
    let published = publish_first_bytes_in_workspace(workspace, &bytes, validate)?;
    if let Err(error) = published.cleanup {
        eprintln!("semctx: published verification state; staging cleanup failed: {error}");
    }
    Ok(())
}

#[cfg(unix)]
struct FirstPublication {
    cleanup: io::Result<()>,
}

#[cfg(unix)]
fn publish_first_bytes_in_workspace(
    workspace: std::os::fd::BorrowedFd<'_>,
    bytes: &[u8],
    validate: impl FnOnce(&std::ffi::OsStr) -> io::Result<()>,
) -> io::Result<FirstPublication> {
    use rustix::fs::{AtFlags, Mode, OFlags, fstat, linkat, openat, statat, unlinkat};
    use std::fs::{File, Metadata};
    use std::io::{Read, Seek, Write};
    use std::os::unix::fs::MetadataExt;

    let suffix = getrandom::u64().map_err(io::Error::other)?;
    let temporary = format!(".verification-state-{suffix:016x}");
    let mut staged = File::from(openat(
        workspace,
        temporary.as_str(),
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH,
    )?);
    let changed = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "staged verification state changed",
        )
    };
    let require_named_stage = |file: &File| -> io::Result<()> {
        let held = fstat(file)?;
        let named =
            statat(workspace, temporary.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(|error| {
                match error {
                    rustix::io::Errno::NOENT => changed(),
                    _ => error.into(),
                }
            })?;
        if held.st_dev != named.st_dev || held.st_ino != named.st_ino {
            return Err(changed());
        }
        Ok(())
    };
    let snapshot = |metadata: &Metadata| {
        (
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
    };
    let result: io::Result<()> = (|| {
        staged.write_all(bytes)?;
        let before = staged.metadata()?;
        validate(std::ffi::OsStr::new(&temporary))?;
        let mut current = Vec::new();
        staged.rewind()?;
        (&mut staged)
            .take(bytes.len() as u64 + 1)
            .read_to_end(&mut current)?;
        if current != bytes || snapshot(&before) != snapshot(&staged.metadata()?) {
            return Err(changed());
        }
        require_named_stage(&staged)?;
        linkat(
            workspace,
            temporary.as_str(),
            workspace,
            "verification-state.json",
            AtFlags::empty(),
        )?;
        Ok(())
    })();
    let cleanup = require_named_stage(&staged).and_then(|()| {
        unlinkat(workspace, temporary.as_str(), AtFlags::empty()).map_err(io::Error::from)
    });
    result?;
    Ok(FirstPublication { cleanup })
}

pub use git_evidence::{
    capture_single_unstaged_git_observation_with_clean_preimage, fingerprint_verification_source,
    reconstruct_checked_out_clean_git_state, reconstruct_clean_parent_git_state,
};
