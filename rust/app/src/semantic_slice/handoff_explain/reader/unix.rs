use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, openat, statat};
use rustix::io::Errno;

use crate::anchored_local_read::{open_nofollow_directory_chain, same_node, same_snapshot};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const RECORD: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

use super::{DIRECTORIES, READ_LIMIT, ReadRefusal};

pub(super) fn read_bytes(root: &Path, name: &str) -> Result<Vec<u8>, ReadRefusal> {
    let (parent, anchor) = open_parent(root)?;
    let before = lookup_file(&parent, name)?;
    let file = openat(&parent, name, RECORD, Mode::empty()).map_err(|_| ReadRefusal::Invalid)?;
    let opened = fstat(&file).map_err(|_| ReadRefusal::Invalid)?;
    if !same_node(&before, &opened)
        || FileType::from_raw_mode(opened.st_mode) != FileType::RegularFile
    {
        return Err(ReadRefusal::Invalid);
    }
    let file = File::from(file);
    let mut bytes = Vec::new();
    (&file)
        .take(READ_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadRefusal::Invalid)?;
    if bytes.len() as u64 > READ_LIMIT {
        return Err(ReadRefusal::Invalid);
    }
    let (current_parent, current_anchor) = open_parent(root).map_err(|_| ReadRefusal::Invalid)?;
    let current_file = lookup_file(&current_parent, name).map_err(|_| ReadRefusal::Invalid)?;
    let after = fstat(&file).map_err(|_| ReadRefusal::Invalid)?;
    if !anchor
        .iter()
        .zip(&current_anchor)
        .all(|(left, right)| same_node(left, right))
        || !same_snapshot(&before, &after)
        || !same_snapshot(&before, &current_file)
    {
        return Err(ReadRefusal::Invalid);
    }

    Ok(bytes)
}

type DirectoryChain = Vec<Stat>;

fn open_parent(root: &Path) -> Result<(OwnedFd, DirectoryChain), ReadRefusal> {
    let mut parent = open_root(root)?;
    let mut chain = Vec::with_capacity(DIRECTORIES.len() + 1);
    chain.push(fstat(&parent).map_err(|_| ReadRefusal::Invalid)?);
    for &component in DIRECTORIES {
        let entry =
            statat(&parent, component, AtFlags::SYMLINK_NOFOLLOW).map_err(lookup_refusal)?;
        match FileType::from_raw_mode(entry.st_mode) {
            FileType::Directory => {}
            FileType::Symlink => return Err(ReadRefusal::UnsafePath),
            _ => return Err(ReadRefusal::Invalid),
        }
        let next = openat(&parent, component, DIRECTORY, Mode::empty())
            .map_err(|_| ReadRefusal::Invalid)?;
        if !same_node(&entry, &fstat(&next).map_err(|_| ReadRefusal::Invalid)?) {
            return Err(ReadRefusal::Invalid);
        }
        parent = next;
        chain.push(fstat(&parent).map_err(|_| ReadRefusal::Invalid)?);
    }
    Ok((parent, chain))
}

fn open_root(root: &Path) -> Result<OwnedFd, ReadRefusal> {
    open_nofollow_directory_chain(root)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::InvalidInput {
                ReadRefusal::Invalid
            } else {
                ReadRefusal::UnsafePath
            }
        })?
        .pop()
        .ok_or(ReadRefusal::Invalid)
}

fn lookup_file(parent: &OwnedFd, name: &str) -> Result<Stat, ReadRefusal> {
    let entry = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(lookup_refusal)?;
    match FileType::from_raw_mode(entry.st_mode) {
        FileType::RegularFile => Ok(entry),
        FileType::Symlink => Err(ReadRefusal::UnsafePath),
        _ => Err(ReadRefusal::Invalid),
    }
}

fn lookup_refusal(error: Errno) -> ReadRefusal {
    if error == Errno::NOENT {
        ReadRefusal::Missing
    } else {
        ReadRefusal::Invalid
    }
}
