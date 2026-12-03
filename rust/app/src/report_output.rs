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

#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-support-preview"))
))]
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

    #[cfg(feature = "windows-support-preview")]
    pub(super) fn create(target: &Path, contents: &[u8]) -> Result<(), OutputError> {
        use windows_sys::Win32::Foundation::GENERIC_WRITE;
        use windows_sys::Win32::Storage::FileSystem::DELETE;

        if !ordinary(target) {
            return Err(unsupported_path());
        }
        let parent = target.parent().ok_or_else(unsupported_path)?;
        let name = target.file_name().ok_or_else(unsupported_path)?;
        let mut ancestors: Vec<_> = parent.ancestors().collect();
        ancestors.reverse();
        let anchors = ancestors
            .into_iter()
            .map(open_directory)
            .collect::<Result<Vec<_>, _>>()?;
        let directory = anchors.last().ok_or_else(unsupported_path)?;
        no_existing_entry(target)?;

        let file = tempfile::Builder::new()
            .prefix(".semctx-report-")
            .rand_bytes(18)
            .suffix(".tmp")
            .disable_cleanup(true)
            .make_in(parent, |path| {
                OpenOptions::new()
                    .write(true)
                    .access_mode(GENERIC_WRITE | DELETE)
                    .share_mode(FILE_SHARE_READ)
                    .create_new(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)
            })?;
        let mut stage = CreationStage {
            file,
            published: false,
        };
        let metadata = stage.file.as_file().metadata()?;
        if metadata.is_file() && !reparse(&metadata) {
            stage.file.write_all(contents)?;
            stage.file.as_file().sync_all()?;
            no_existing_entry(target)?;
            rename_for_first_report(stage.file.as_file(), directory, name)?;
            stage.published = true;
            return Ok(());
        }
        Err(unsupported_path())
    }

    #[cfg(feature = "windows-support-preview")]
    fn no_existing_entry(path: &Path) -> Result<(), OutputError> {
        match fs::symlink_metadata(path) {
            Ok(entry) if reparse(&entry) => Err(OutputError::Linked(path.to_owned())),
            Ok(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists).into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(feature = "windows-support-preview")]
    fn rename_for_first_report(
        file: &File,
        directory: &File,
        name: &std::ffi::OsStr,
    ) -> io::Result<()> {
        use std::mem::{offset_of, size_of};
        use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_RENAME_INFO, FileRenameInfoEx, SetFileInformationByHandle,
        };

        let wide: Vec<u16> = name.encode_wide().chain([0]).collect();
        let name_bytes =
            u32::try_from((wide.len() - 1) * size_of::<u16>()).map_err(io::Error::other)?;
        let name_offset = offset_of!(FILE_RENAME_INFO, FileName);
        let count = name_offset + wide.len() * size_of::<u16>();
        let buffer_length = u32::try_from(count).map_err(io::Error::other)?;
        let mut buffer = vec![0usize; count.div_ceil(size_of::<usize>())];
        let storage = buffer.as_mut_ptr().cast::<u8>();
        let info = storage.cast::<FILE_RENAME_INFO>();
        // FileRenameInfoEx resolves a relative leaf against RootDirectory. Zero flags forbid replacement.
        let result = unsafe {
            (*info).Anonymous.Flags = 0;
            (*info).RootDirectory = directory.as_raw_handle();
            (*info).FileNameLength = name_bytes;
            std::ptr::copy_nonoverlapping(
                wide.as_ptr(),
                storage.add(name_offset).cast::<u16>(),
                wide.len(),
            );
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileRenameInfoEx,
                info.cast(),
                buffer_length,
            )
        };
        if result == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    #[cfg(feature = "windows-support-preview")]
    struct CreationStage {
        file: tempfile::NamedTempFile,
        published: bool,
    }

    #[cfg(feature = "windows-support-preview")]
    impl Drop for CreationStage {
        fn drop(&mut self) {
            use std::{mem::size_of, os::windows::io::AsRawHandle};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
            };

            if self.published {
                return;
            }
            let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
            // FileDispositionInfo removes the staged entry through its live DELETE handle when it closes.
            unsafe {
                SetFileInformationByHandle(
                    self.file.as_file().as_raw_handle(),
                    FileDispositionInfo,
                    std::ptr::from_mut(&mut disposition).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                );
            }
        }
    }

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

    #[cfg(all(test, feature = "windows-support-preview"))]
    mod create_tests {
        use super::{OutputError, create};
        use std::{fs, io};

        #[test]
        fn first_report_keeps_exact_bytes_and_refuses_an_incumbent() {
            let temporary = tempfile::tempdir().unwrap();
            let target = temporary.path().join("report.json");
            let contents = "{\"detail\":\"café\"}\n".as_bytes();
            create(&target, contents).unwrap();
            assert_eq!(fs::read(&target).unwrap(), contents);
            assert!(
                matches!(create(&target, b"successor"), Err(OutputError::Io(error))
                if error.kind() == io::ErrorKind::AlreadyExists)
            );
            assert_eq!(fs::read(&target).unwrap(), contents);
            assert_eq!(fs::read_dir(temporary.path()).unwrap().count(), 1);
        }

        #[test]
        fn rename_from_owned_handle_refuses_an_existing_leaf() {
            use super::{open_directory, rename_for_first_report};
            use std::{ffi::OsStr, os::windows::fs::OpenOptionsExt};
            use windows_sys::Win32::Foundation::GENERIC_WRITE;
            use windows_sys::Win32::Storage::FileSystem::DELETE;

            let temporary = tempfile::tempdir().unwrap();
            let dir = temporary.path();
            let existing = dir.join("report.json");
            let staged = dir.join("staging.tmp");
            fs::write(&existing, b"incumbent").unwrap();
            let file = fs::OpenOptions::new()
                .access_mode(GENERIC_WRITE | DELETE)
                .write(true)
                .create_new(true)
                .open(&staged)
                .unwrap();
            let directory = open_directory(dir).unwrap();
            assert!(rename_for_first_report(&file, &directory, OsStr::new("report.json")).is_err());
            assert_eq!(fs::read(&existing).unwrap(), b"incumbent");
            assert!(staged.exists());
        }

        #[test]
        fn refuses_a_junction_parent_without_creating_its_target_file() {
            let temporary = tempfile::tempdir().unwrap();
            let ordinary = temporary.path().join("ordinary");
            let linked = temporary.path().join("linked");
            fs::create_dir(&ordinary).unwrap();
            let output = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&linked)
                .arg(&ordinary)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let target = linked.join("report.json");
            assert!(
                matches!(create(&target, b"report"), Err(OutputError::Linked(path)) if path == linked)
            );
            assert_eq!(fs::read_dir(&ordinary).unwrap().count(), 0);
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::{OutputError, Path, unsupported_path};

    pub(super) fn replace(_: &Path, _: &Path, _: &[u8]) -> Result<(), OutputError> {
        Err(unsupported_path())
    }
}
