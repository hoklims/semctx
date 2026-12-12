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
    if !root.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("expected an ordinary repository root"));
    }
    let canonical_root = root.canonicalize()?;
    let descriptor = open(&canonical_root, DIRECTORY, Mode::empty())?;
    Ok((canonical_root, Directory(descriptor)))
}

impl Directory {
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

    pub(super) fn read_file(&self, name: &str) -> io::Result<File> {
        let descriptor = openat(&self.0, name, REGULAR, Mode::empty())?;
        if FileType::from_raw_mode(fstat(&descriptor)?.st_mode) != FileType::RegularFile {
            return Err(io::Error::other("expected contained regular file"));
        }
        Ok(File::from(descriptor))
    }
}
