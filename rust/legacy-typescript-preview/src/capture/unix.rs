use super::Entry;
use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, fstat, open, openat, statat};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::DIRECTORY);
const REGULAR: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

pub(super) struct Directory(OwnedFd);

pub(super) fn open_root(root: &Path) -> io::Result<(PathBuf, Directory)> {
    if !root.is_absolute() || !root.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("expected an ordinary repository root"));
    }
    let canonical_root = root.canonicalize()?;
    if canonical_root != root {
        return Err(io::Error::other(
            "expected canonical physical repository root",
        ));
    }
    let descriptor = open(&canonical_root, DIRECTORY, Mode::empty())?;
    Ok((canonical_root, Directory(descriptor)))
}

impl Directory {
    #[cfg(any(
        feature = "typescript-python-observation-witness",
        all(
            feature = "linux-arm64-flat-v8-test-witness",
            target_os = "linux",
            target_arch = "aarch64"
        ),
        all(
            feature = "linux-x64-flat-v8-witness",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "macos-closed-v8-worker",
            target_os = "macos",
            target_arch = "aarch64"
        )
    ))]
    pub(super) fn same_identity(&self, other: &Self) -> io::Result<bool> {
        let first = fstat(&self.0)?;
        let second = fstat(&other.0)?;
        Ok(first.st_dev == second.st_dev && first.st_ino == second.st_ino)
    }

    pub(super) fn child(&self, name: &str) -> io::Result<Self> {
        Ok(Self(openat(&self.0, name, DIRECTORY, Mode::empty())?))
    }

    pub(super) fn entries(&self) -> io::Result<impl Iterator<Item = io::Result<String>>> {
        Ok(Dir::read_from(&self.0)?.map(|entry| {
            Ok(entry?
                .file_name()
                .to_str()
                .map_err(io::Error::other)?
                .to_owned())
        }))
    }

    pub(super) fn entry(&self, name: &str) -> io::Result<Entry> {
        let stat = statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => Entry::Regular,
            FileType::Directory => Entry::Directory,
            FileType::Symlink => Entry::Link,
            _ => Entry::Other,
        })
    }

    pub(super) fn case_insensitive_file(&self, name: &str, alternate: &str) -> io::Result<bool> {
        let flags = AtFlags::SYMLINK_NOFOLLOW;
        let exact = statat(&self.0, name, flags)?;
        let alternate = match statat(&self.0, alternate, flags) {
            Ok(value) => value,
            Err(error) if error == rustix::io::Errno::NOENT => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        Ok(
            FileType::from_raw_mode(exact.st_mode) == FileType::RegularFile
                && FileType::from_raw_mode(alternate.st_mode) == FileType::RegularFile
                && exact.st_dev == alternate.st_dev
                && exact.st_ino == alternate.st_ino,
        )
    }

    #[cfg(feature = "typescript-python-observation-witness")]
    pub(super) fn read_relative_file(&self, name: &str) -> io::Result<File> {
        match name.split_once('/') {
            Some((parent, rest)) => self.child(parent)?.read_relative_file(rest),
            None => self.read_file(name),
        }
    }

    pub(super) fn read_file(&self, name: &str) -> io::Result<File> {
        let descriptor = openat(&self.0, name, REGULAR, Mode::empty())?;
        if FileType::from_raw_mode(fstat(&descriptor)?.st_mode) != FileType::RegularFile {
            return Err(io::Error::other("expected contained regular file"));
        }
        Ok(File::from(descriptor))
    }
}
