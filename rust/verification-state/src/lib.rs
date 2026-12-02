use serde::{Deserialize, Serialize};
use std::io;

mod git_evidence;
pub use git_evidence::capture_clean_git_state;

#[cfg(unix)]
mod replace;
#[cfg(unix)]
pub use replace::{PriorBaseline, capture_baseline, replace_baseline};

#[cfg(windows)]
mod windows_publication;
#[cfg(windows)]
pub use windows_publication::publish_first;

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
    use rustix::fs::{AtFlags, Mode, OFlags, linkat, open, openat, unlinkat};
    use std::io::Write;

    let bytes = verification_state_bytes(input)?;
    let directory = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let root = open(root, directory, Mode::empty())?;
    let workspace = openat(&root, ".semctx", directory, Mode::empty())?;
    let suffix = getrandom::u64().map_err(io::Error::other)?;
    let temporary = format!(".verification-state-{suffix:016x}");
    let descriptor = openat(
        &workspace,
        temporary.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH,
    )?;
    let result = (|| {
        let mut file = std::fs::File::from(descriptor);
        file.write_all(&bytes)?;
        drop(file);
        linkat(
            &workspace,
            temporary.as_str(),
            &workspace,
            "verification-state.json",
            AtFlags::empty(),
        )?;
        Ok(())
    })();
    let cleanup = unlinkat(&workspace, temporary.as_str(), AtFlags::empty());
    result.and_then(|()| cleanup.map_err(io::Error::from))
}
