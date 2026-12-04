use super::DIRECTORY;
use crate::anchored_local_read::{open_nofollow_directory_chain, same_snapshot};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, openat, statat};
use semctx_index_write::FirstIndexWorkspace;
use semctx_sql_index::revalidate_sql_v2_local_inventory;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Component, Path};

const MAX_TRACKED_BYTES: u64 = 256 * 1024 * 1024;

pub(super) struct Snapshot(Vec<(Stat, [u8; 32])>);

impl Snapshot {
    pub(super) fn read(anchor: &FirstIndexWorkspace, capture: &Value) -> io::Result<Self> {
        let root = anchor.root_path();
        anchor.current_workspace()?;
        revalidate_sql_v2_local_inventory(root, capture)?;
        let chain = open_nofollow_directory_chain(root)?;
        let rooted = chain
            .last()
            .ok_or_else(|| io::Error::other("missing SQL root"))?;
        let candidates = capture["candidates"]
            .as_array()
            .ok_or_else(|| io::Error::other("missing SQL v2 discovery inventory"))?;
        let mut remaining = MAX_TRACKED_BYTES;
        let entries = candidates
            .iter()
            .map(|candidate| {
                let path = candidate["relPath"]
                    .as_str()
                    .ok_or_else(|| io::Error::other("invalid SQL v2 discovery path"))?;
                read_entry(rooted.as_fd(), Path::new(path), &mut remaining)
            })
            .collect::<io::Result<Vec<_>>>()?;
        revalidate_sql_v2_local_inventory(root, capture)?;
        anchor.current_workspace()?;
        Ok(Self(entries))
    }

    pub(super) fn require_current(
        &self,
        anchor: &FirstIndexWorkspace,
        capture: &Value,
    ) -> io::Result<()> {
        let current = Self::read(anchor, capture)?;
        if self.0.len() != current.0.len()
            || self.0.iter().zip(&current.0).any(
                |((before_stat, before_digest), (after_stat, after_digest))| {
                    !same_input(before_stat, after_stat) || before_digest != after_digest
                },
            )
        {
            return Err(io::Error::other(
                "SQL v2 tracked local inputs changed before report",
            ));
        }
        Ok(())
    }
}

fn read_entry(
    root: BorrowedFd<'_>,
    path: &Path,
    remaining: &mut u64,
) -> io::Result<(Stat, [u8; 32])> {
    let source = path
        .file_name()
        .ok_or_else(|| io::Error::other("missing SQL v2 file name"))?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing SQL v2 parent"))?;
    let mut directories = Vec::new();
    for component in parent.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::other("expected relative SQL v2 path"));
        };
        let directory = directories.last().map_or(root, AsFd::as_fd);
        directories.push(openat(directory, name, DIRECTORY, Mode::empty())?);
    }
    let parent = directories.last().map_or(root, AsFd::as_fd);
    let file = File::from(openat(
        parent,
        source,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let before = fstat(&file)?;
    let len = u64::try_from(before.st_size).map_err(io::Error::other)?;
    if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile || len > *remaining {
        return Err(io::Error::other(
            "unsupported SQL v2 tracked file size or type",
        ));
    }
    let mut bytes = (&file).take(len + 1);
    let mut buffer = [0; 64 * 1024];
    let mut digest = Sha256::new();
    loop {
        let count = bytes.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    if bytes.limit() != 1
        || !same_input(&before, &fstat(&file)?)
        || !same_input(&before, &statat(parent, source, AtFlags::SYMLINK_NOFOLLOW)?)
    {
        return Err(io::Error::other(
            "SQL v2 tracked input changed while reading",
        ));
    }
    *remaining -= len;
    Ok((before, digest.finalize().into()))
}

fn same_input(left: &Stat, right: &Stat) -> bool {
    left.st_mode == right.st_mode && same_snapshot(left, right)
}
