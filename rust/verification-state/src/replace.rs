use crate::{is_hex, verification_state_bytes};
use rustix::fs::{AtFlags, FlockOperation, Mode, OFlags, flock, open, openat, renameat, unlinkat};
use serde_json::Value;
use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const BASELINE: &str = "verification-state.json";
const BASELINE_LIMIT: u64 = 64 * 1024;
const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub struct PriorBaseline {
    workspace: File,
    file: File,
    bytes: Vec<u8>,
}

impl PriorBaseline {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

pub fn capture_baseline(root: &Path) -> io::Result<PriorBaseline> {
    let workspace = open_workspace(root)?;
    let mut file = open_baseline(&workspace)?;
    let bytes = read_baseline(&mut file)?;
    validate_baseline(&bytes)?;
    Ok(PriorBaseline {
        workspace,
        file,
        bytes,
    })
}

pub fn replace_baseline(root: &Path, prior: &PriorBaseline, input: &str) -> io::Result<()> {
    let bytes = verification_state_bytes(input)?;
    validate_baseline(&bytes)?;
    let workspace = open_workspace(root)?;
    if !same_identity(&workspace.metadata()?, &prior.workspace.metadata()?) {
        return Err(changed());
    }
    let current = open_baseline(&workspace)?;
    flock(&current, FlockOperation::NonBlockingLockExclusive)?;
    check_unchanged(root, &workspace, prior)?;
    let suffix = getrandom::u64().map_err(io::Error::other)?;
    let temporary = format!(".verification-state-{suffix:016x}");
    let file = openat(
        &workspace,
        temporary.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH,
    )?;
    let result = (|| {
        File::from(file).write_all(&bytes)?;
        check_unchanged(root, &workspace, prior)?;
        renameat(&workspace, temporary.as_str(), &workspace, BASELINE)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = unlinkat(&workspace, temporary.as_str(), AtFlags::empty());
    }
    result
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "prior verification baseline changed",
    )
}

fn open_workspace(root: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let root = open(root, flags, Mode::empty())?;
    Ok(openat(&root, ".semctx", flags, Mode::empty())?.into())
}

fn open_baseline(workspace: &File) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = File::from(openat(workspace, BASELINE, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected regular verification baseline",
        ));
    }
    Ok(file)
}

fn read_baseline(file: &mut File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(BASELINE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > BASELINE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "verification baseline exceeds capture limit",
        ));
    }
    Ok(bytes)
}

fn same_identity(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
}

fn check_unchanged(root: &Path, workspace: &File, prior: &PriorBaseline) -> io::Result<()> {
    if !same_identity(&open_workspace(root)?.metadata()?, &workspace.metadata()?) {
        return Err(changed());
    }
    let mut observed = open_baseline(workspace)?;
    if !same_identity(&observed.metadata()?, &prior.file.metadata()?)
        || read_baseline(&mut observed)? != prior.bytes
    {
        return Err(changed());
    }
    Ok(())
}

fn validate_baseline(bytes: &[u8]) -> io::Result<()> {
    let state: Value = serde_json::from_slice(bytes)?;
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
