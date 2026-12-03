use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use tempfile::NamedTempFile;
use windows_sys::Win32::Foundation::GENERIC_WRITE;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileDispositionInfo, FileRenameInfoEx, SetFileInformationByHandle,
};

const FILE_RENAME_REPLACE_IF_EXISTS: u32 = 0x0000_0001;
const FILE_RENAME_POSIX_SEMANTICS: u32 = 0x0000_0002;

pub fn publish_first(root: &Path, input: &str) -> io::Result<()> {
    publish_first_if(root, input, |_| Ok(()))
}

pub fn publish_first_if(
    root: &Path,
    input: &str,
    validate: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let bytes = super::verification_state_bytes(input)?;
    let (workspace, _directories) = open_workspace(root)?;
    let file = tempfile::Builder::new()
        .prefix(".verification-state-")
        .disable_cleanup(true)
        .make_in(&workspace, |path| {
            OpenOptions::new()
                .write(true)
                .access_mode(GENERIC_WRITE | DELETE)
                .share_mode(FILE_SHARE_READ)
                .create_new(true)
                .open(path)
        })?;
    let mut stage = Stage {
        file,
        published: false,
    };
    stage.file.write_all(&bytes)?;
    stage.file.as_file().sync_all()?;
    validate(stage.file.path())?;
    rename_baseline(
        stage.file.as_file(),
        &workspace.join("verification-state.json"),
        BaselineRename::First,
    )?;
    stage.published = true;
    Ok(())
}

struct Stage {
    file: NamedTempFile,
    published: bool,
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: FileDispositionInfo reads the SDK structure and marks the live DELETE handle's file.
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

pub(crate) enum BaselineRename {
    First,
    Replace,
}

pub(crate) fn rename_baseline(
    source: &File,
    destination: &Path,
    mode: BaselineRename,
) -> io::Result<()> {
    let path: Vec<u16> = destination.as_os_str().encode_wide().chain([0]).collect();
    let name_bytes =
        u32::try_from((path.len() - 1) * size_of::<u16>()).map_err(io::Error::other)?;
    let name_offset = offset_of!(FILE_RENAME_INFO, FileName);
    let required = name_offset + path.len() * size_of::<u16>();
    let buffer_bytes = u32::try_from(required).map_err(io::Error::other)?;
    let mut buffer = vec![0usize; required.div_ceil(size_of::<usize>())];
    let storage = buffer.as_mut_ptr().cast::<u8>();
    let info = storage.cast::<FILE_RENAME_INFO>();

    let flags = match mode {
        BaselineRename::First => 0,
        BaselineRename::Replace => FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS,
    };

    // SAFETY: FileRenameInfoEx reads the aligned header and trailing UTF-16 absolute destination.
    // The source handle and buffer remain live until the call returns.
    let result = unsafe {
        (*info).Anonymous.Flags = flags;
        (*info).RootDirectory = std::ptr::null_mut();
        (*info).FileNameLength = name_bytes;
        let name = storage.add(name_offset).cast::<u16>();
        std::ptr::copy_nonoverlapping(path.as_ptr(), name, path.len());
        SetFileInformationByHandle(
            source.as_raw_handle(),
            FileRenameInfoEx,
            info.cast(),
            buffer_bytes,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) fn open_workspace(root: &Path) -> io::Result<(PathBuf, Vec<File>)> {
    if !ordinary_components(root) || root.has_root() && !root.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "verification state requires an ordinary local path",
        ));
    }
    let root = std::path::absolute(root)?;
    if !ordinary_components(&root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "verification state requires an ordinary local path",
        ));
    }

    let workspace = root.join(".semctx");
    let ancestors: Vec<_> = workspace.ancestors().collect();
    let directories = ancestors
        .into_iter()
        .rev()
        .map(open_directory)
        .collect::<io::Result<Vec<_>>>()?;
    Ok((workspace, directories))
}

fn ordinary_components(path: &Path) -> bool {
    path.components().all(|component| match component {
        Component::Prefix(prefix) => {
            path.is_absolute() && matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        Component::Normal(name) => name
            .to_str()
            .is_some_and(|name| !name.ends_with(['.', ' ']) && !name.contains([':', '/'])),
        Component::ParentDir => false,
        _ => true,
    })
}

fn open_directory(path: &Path) -> io::Result<File> {
    let handle = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = handle.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "verification state requires an ordinary directory",
        ));
    }
    Ok(handle)
}
