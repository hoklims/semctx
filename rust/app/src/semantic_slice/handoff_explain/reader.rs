#![cfg(unix)]
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, open, openat, statat};
use rustix::io::Errno;
use serde_json::Value;

const DIRECTORIES: &[&str] = &[".semctx", "working", "handoffs", "v2"];
const READ_LIMIT: u64 = 1024 * 1024;
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const RECORD: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadRefusal {
    Missing,
    Invalid,
    UnsafePath,
    UnsupportedVersion,
}

impl ReadRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::Missing => "ARTIFACT_MISSING",
            Self::Invalid | Self::UnsafePath => "ARTIFACT_INVALID",
            Self::UnsupportedVersion => "UNSUPPORTED_VERSION",
        }
    }
}

pub fn read_stored_handoff(
    root: &Path,
    capsule_hash: &str,
    validate_record: impl FnOnce(&Value) -> bool,
) -> Result<Value, ReadRefusal> {
    let record = read_stored_handoff_address(root, capsule_hash, validate_record)?;
    if record["capsule"]["capsuleHash"] != capsule_hash {
        return Err(ReadRefusal::Invalid);
    }
    Ok(record)
}

pub(in crate::semantic_slice) fn read_stored_handoff_address(
    root: &Path,
    capsule_hash: &str,
    validate_record: impl FnOnce(&Value) -> bool,
) -> Result<Value, ReadRefusal> {
    if !root.is_absolute() {
        return Err(ReadRefusal::Invalid);
    }
    let digest = capsule_hash
        .strip_prefix("sha256:")
        .filter(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or(ReadRefusal::Invalid)?;
    let name = format!("{digest}.json");
    let (parent, anchor) = open_parent(root)?;
    let before = lookup_file(&parent, &name)?;
    let file =
        openat(&parent, name.as_str(), RECORD, Mode::empty()).map_err(|_| ReadRefusal::Invalid)?;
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
    let current_file = lookup_file(&current_parent, &name).map_err(|_| ReadRefusal::Invalid)?;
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

    let text = std::str::from_utf8(&bytes).map_err(|_| ReadRefusal::Invalid)?;
    let record: Value = serde_json::from_str(text).map_err(|_| ReadRefusal::Invalid)?;
    if record
        .get("schemaVersion")
        .is_some_and(|version| version.as_f64() != Some(2.0))
    {
        return Err(ReadRefusal::UnsupportedVersion);
    }
    if record["schemaVersion"].as_f64() != Some(2.0)
        || record["kind"] != "control_handoff_record"
        || !validate_record(&record)
        || semctx_canonical::canonical_json(&record).as_deref() != Ok(text)
    {
        return Err(ReadRefusal::Invalid);
    }
    Ok(record)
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
    let mut components = root.components();
    if components.next() != Some(Component::RootDir) {
        return Err(ReadRefusal::Invalid);
    }
    let mut current = open("/", DIRECTORY, Mode::empty()).map_err(|_| ReadRefusal::Invalid)?;
    for component in components {
        let Component::Normal(name) = component else {
            return Err(ReadRefusal::Invalid);
        };
        current = openat(&current, name, DIRECTORY, Mode::empty())
            .map_err(|_| ReadRefusal::UnsafePath)?;
    }
    Ok(current)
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

fn same_node(left: &Stat, right: &Stat) -> bool {
    left.st_dev == right.st_dev && left.st_ino == right.st_ino
}

fn same_snapshot(left: &Stat, right: &Stat) -> bool {
    same_node(left, right)
        && left.st_size == right.st_size
        && left.st_mtime == right.st_mtime
        && left.st_mtime_nsec == right.st_mtime_nsec
        && left.st_ctime == right.st_ctime
        && left.st_ctime_nsec == right.st_ctime_nsec
}
