use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub(crate) enum OutputError {
    Linked(PathBuf),
    Io(io::Error),
}

impl From<io::Error> for OutputError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn unsupported_path() -> OutputError {
    OutputError::Io(io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected an ordinary report destination",
    ))
}

pub(crate) fn absolute(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut resolved = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(component.as_os_str());
        }
    }
    Ok(resolved)
}

pub(crate) fn replace(root: &Path, destination: &Path, contents: &[u8]) -> Result<(), OutputError> {
    if !destination.is_absolute()
        || destination
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err(unsupported_path());
    }
    platform::replace(&absolute(root)?, destination, contents)
}

#[cfg(all(unix, feature = "native-only"))]
pub(crate) fn create(destination: &Path, contents: &[u8]) -> Result<(), OutputError> {
    platform::create(destination, contents)
}

#[cfg(unix)]
mod platform {
    use super::{OutputError, Path, unsupported_path};
    use rustix::fd::OwnedFd;
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, open, openat, renameat, statat, unlinkat};
    use rustix::io::Errno;
    use std::{ffi::OsStr, fs::File, io, io::Write};

    const DIRECTORY: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC);

    impl From<Errno> for OutputError {
        fn from(error: Errno) -> Self {
            io::Error::from(error).into()
        }
    }

    pub(super) fn replace(root: &Path, target: &Path, contents: &[u8]) -> Result<(), OutputError> {
        let parent = target.parent().ok_or_else(unsupported_path)?;
        let name = target.file_name().ok_or_else(unsupported_path)?;
        let directory = if let Ok(inside) = parent.strip_prefix(root) {
            let mut directory = open(root, DIRECTORY, Mode::empty())?;
            let mut resolved = root.to_path_buf();
            for entry in inside {
                resolved.push(entry);
                no_link(&directory, entry, &resolved)?;
                directory = openat(
                    &directory,
                    entry,
                    DIRECTORY | OFlags::NOFOLLOW,
                    Mode::empty(),
                )?;
            }
            directory
        } else {
            open(parent, DIRECTORY, Mode::empty())?
        };
        no_link(&directory, name, target)?;
        let nonce = getrandom::u64().map_err(io::Error::other)?;
        let temporary = format!(".semctx-report-{nonce:016x}.tmp");
        let descriptor = openat(
            &directory,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o644),
        )?;
        let result = (|| {
            File::from(descriptor).write_all(contents)?;
            no_link(&directory, name, target)?;
            renameat(&directory, temporary.as_str(), &directory, name)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = unlinkat(&directory, temporary.as_str(), AtFlags::empty());
        }
        result
    }

    #[cfg(feature = "native-only")]
    pub(super) fn create(target: &Path, contents: &[u8]) -> Result<(), OutputError> {
        let parent = target.parent().ok_or_else(unsupported_path)?;
        let name = target.file_name().ok_or_else(unsupported_path)?;
        let mut components = parent.components();
        if components.next() != Some(std::path::Component::RootDir) {
            return Err(unsupported_path());
        }
        let nofollow = DIRECTORY | OFlags::NOFOLLOW;
        let mut directory = open("/", nofollow, Mode::empty())?;
        let mut resolved = std::path::PathBuf::from("/");
        for component in components {
            let std::path::Component::Normal(entry) = component else {
                return Err(unsupported_path());
            };
            resolved.push(entry);
            no_link(&directory, entry, &resolved)?;
            directory = openat(&directory, entry, nofollow, Mode::empty())?;
        }
        no_link(&directory, name, target)?;
        let descriptor = match openat(
            &directory,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o666),
        ) {
            Ok(descriptor) => descriptor,
            Err(error @ Errno::EXIST) => {
                no_link(&directory, name, target)?;
                return Err(error.into());
            }
            Err(error) => return Err(error.into()),
        };
        File::from(descriptor).write_all(contents)?;
        Ok(())
    }

    fn no_link(directory: &OwnedFd, entry: &OsStr, path: &Path) -> Result<(), OutputError> {
        match statat(directory, entry, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink => {
                Err(OutputError::Linked(path.to_owned()))
            }
            Ok(_) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::{OutputError, Path, unsupported_path};
    use std::fs::{self, File, Metadata, OpenOptions};
    use std::io::{self, Write};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Component, Prefix};

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;

    pub(super) fn replace(_: &Path, target: &Path, contents: &[u8]) -> Result<(), OutputError> {
        if !ordinary(target) {
            return Err(unsupported_path());
        }
        let parent = target.parent().ok_or_else(unsupported_path)?;
        let ancestors: Vec<_> = parent.ancestors().collect();
        let _anchors = ancestors
            .into_iter()
            .rev()
            .map(open_directory)
            .collect::<Result<Vec<_>, _>>()?;
        no_link(target)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(".semctx-report-")
            .rand_bytes(18)
            .suffix(".tmp")
            .make_in(parent, |path| {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)
            })?;
        let entry = temporary.as_file().metadata()?;
        if !entry.is_file() || reparse(&entry) {
            return Err(unsupported_path());
        }
        temporary.write_all(contents)?;
        no_link(target)?;
        temporary.persist(target).map_err(|persist| persist.error)?;
        Ok(())
    }

    fn ordinary(path: &Path) -> bool {
        path.is_absolute()
            && path.components().all(|component| match component {
                Component::Prefix(prefix) => {
                    matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
                }
                Component::Normal(name) => name
                    .to_str()
                    .is_some_and(|name| !name.ends_with(['.', ' ']) && !name.contains([':', '/'])),
                Component::ParentDir => false,
                _ => true,
            })
    }

    fn open_directory(path: &Path) -> Result<File, OutputError> {
        no_link(path)?;
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let entry = handle.metadata()?;
        if reparse(&entry) {
            return Err(OutputError::Linked(path.to_owned()));
        }
        if !entry.is_dir() {
            return Err(unsupported_path());
        }
        Ok(handle)
    }

    fn no_link(path: &Path) -> Result<(), OutputError> {
        match fs::symlink_metadata(path) {
            Ok(entry) if reparse(&entry) => Err(OutputError::Linked(path.to_owned())),
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn reparse(entry: &Metadata) -> bool {
        entry.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::{OutputError, Path, unsupported_path};

    pub(super) fn replace(_: &Path, _: &Path, _: &[u8]) -> Result<(), OutputError> {
        Err(unsupported_path())
    }
}
