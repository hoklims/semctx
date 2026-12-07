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
pub(crate) fn locate_current_dir(
    current: &Path,
    path: impl FnOnce() -> io::Result<std::path::PathBuf>,
) -> io::Result<(std::path::PathBuf, OwnedFd)> {
    let directory = open(current, DIRECTORY, Mode::empty())?;
    Ok((path()?, directory))
}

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

#[cfg(all(unix, feature = "native-only"))]
pub(crate) struct RetainedInput {
    file: std::fs::File,
    pub(crate) bytes: Vec<u8>,
}

#[cfg(all(unix, feature = "native-only"))]
impl RetainedInput {
    pub(crate) fn open(
        parent: std::os::fd::BorrowedFd<'_>,
        name: &std::ffi::OsStr,
    ) -> io::Result<Self> {
        use rustix::fs::FileType;
        use std::io::Read;

        const LIMIT: u64 = 1024 * 1024;
        let file = std::fs::File::from(openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let before = fstat(&file)?;
        if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile
            || before.st_nlink != 1
            || u64::try_from(before.st_size).map_or(true, |length| length > LIMIT)
        {
            return Err(io::Error::other("expected bounded ordinary input"));
        }
        let mut bytes = Vec::new();
        (&file).take(LIMIT + 1).read_to_end(&mut bytes)?;
        if i64::try_from(bytes.len()) != Ok(before.st_size)
            || !same_snapshot(&before, &fstat(&file)?)
            || !same_snapshot(&before, &statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?)
        {
            return Err(io::Error::other("input changed while reading"));
        }
        Ok(Self { file, bytes })
    }

    pub(crate) fn opened_file(&self) -> &std::fs::File {
        &self.file
    }

    pub(crate) fn matches(&self, current: Self) -> io::Result<bool> {
        Ok(same_snapshot(&fstat(&self.file)?, &fstat(&current.file)?)
            && self.bytes == current.bytes)
    }
}

#[cfg(all(unix, feature = "native-only"))]
pub(crate) fn read_git_index(root: &Path) -> io::Result<RetainedInput> {
    let git = open_nofollow_directory_chain(&root.join(".git"))?
        .pop()
        .ok_or_else(|| io::Error::other("missing staged SQL Git directory"))?;
    use std::{ffi::OsStr, os::fd::AsFd};
    RetainedInput::open(git.as_fd(), OsStr::new("index"))
}

#[cfg(windows)]
pub(crate) mod windows;
