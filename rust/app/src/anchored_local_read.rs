#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::path::{Component, Path};

#[cfg(unix)]
use rustix::fs::{AtFlags, Mode, OFlags, Stat, fstat, open, openat, statat};

#[cfg(unix)]
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);

#[cfg(unix)]
pub(crate) fn open_nofollow_directory_chain(root: &Path) -> io::Result<Vec<OwnedFd>> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected ordinary absolute root",
        )
    };
    let mut components = root.components();
    if components.next() != Some(Component::RootDir) {
        return Err(invalid());
    }
    let base = open("/", DIRECTORY, Mode::empty())?;
    let mut chain = vec![base];
    for component in components {
        let Component::Normal(name) = component else {
            return Err(invalid());
        };
        let parent = chain.last().ok_or_else(invalid)?;
        let observed = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let directory = openat(parent, name, DIRECTORY, Mode::empty())?;
        if !same_node(&observed, &fstat(&directory)?) {
            return Err(io::Error::other("directory changed while opening"));
        }
        chain.push(directory);
    }
    Ok(chain)
}

#[cfg(unix)]
pub(crate) fn same_node(left: &Stat, right: &Stat) -> bool {
    left.st_dev == right.st_dev && left.st_ino == right.st_ino
}

#[cfg(unix)]
pub(crate) fn same_snapshot(left: &Stat, right: &Stat) -> bool {
    same_node(left, right)
        && left.st_size == right.st_size
        && left.st_mtime == right.st_mtime
        && left.st_mtime_nsec == right.st_mtime_nsec
        && left.st_ctime == right.st_ctime
        && left.st_ctime_nsec == right.st_ctime_nsec
}

#[cfg(windows)]
pub(crate) mod windows;
