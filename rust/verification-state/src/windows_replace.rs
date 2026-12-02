use crate::windows_publication::open_workspace;
use crate::{validate_baseline, verification_state_bytes};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Foundation::GENERIC_WRITE;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
    FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo,
    FileRenameInfoEx, GetFileInformationByHandleEx, LockFile, SetFileInformationByHandle,
};

const BASELINE: &str = "verification-state.json";
const BASELINE_LIMIT: u64 = 64 * 1024;
const FILE_RENAME_REPLACE_IF_EXISTS: u32 = 0x0000_0001;
const FILE_RENAME_POSIX_SEMANTICS: u32 = 0x0000_0002;

pub struct PriorBaseline {
    directories: Vec<File>,
    file: File,
    bytes: Vec<u8>,
}

impl PriorBaseline {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn revalidate(&self, root: &Path) -> io::Result<()> {
        let (workspace, directories) = open_workspace(root)?;
        if !same_identity(
            workspace_directory(&directories)?,
            workspace_directory(&self.directories)?,
        )? {
            return Err(changed());
        }
        let mut current = open_baseline(&workspace.join(BASELINE), FILE_SHARE_WRITE)?;
        if !same_identity(&current, &self.file)? || read_baseline(&mut current)? != self.bytes {
            return Err(changed());
        }
        Ok(())
    }
}

pub fn capture_baseline(root: &Path) -> io::Result<PriorBaseline> {
    let (workspace, directories) = open_workspace(root)?;
    let mut file = open_baseline(&workspace.join(BASELINE), FILE_SHARE_WRITE)?;
    let bytes = read_baseline(&mut file)?;
    validate_baseline(&bytes)?;
    Ok(PriorBaseline {
        directories,
        file,
        bytes,
    })
}

pub fn replace_baseline(root: &Path, prior: &PriorBaseline, input: &str) -> io::Result<()> {
    replace_baseline_if(root, prior, input, || Ok(()))
}

pub fn replace_baseline_if(
    root: &Path,
    prior: &PriorBaseline,
    input: &str,
    validate: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let bytes = verification_state_bytes(input)?;
    validate_baseline(&bytes)?;
    let (workspace, directories) = open_workspace(root)?;
    let directory = workspace_directory(&directories)?;
    if !same_identity(directory, workspace_directory(&prior.directories)?)? {
        return Err(changed());
    }
    let baseline = workspace.join(BASELINE);
    let mut current = open_baseline(&baseline, 0)?;
    lock_replacement(&current).map_err(|error| phase("lock verification state", error))?;
    if !same_identity(&current, &prior.file)? || read_baseline(&mut current)? != prior.bytes {
        return Err(changed());
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".verification-state-")
        .make_in(&workspace, |path| {
            // Rust's Windows OpenOptions checks creation flags independently of the access mask.
            OpenOptions::new()
                .write(true)
                .access_mode(GENERIC_WRITE | DELETE)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .create_new(true)
                .open(path)
        })
        .map_err(|error| phase("create temporary verification state", error))?;
    temp.write_all(&bytes)
        .map_err(|error| phase("write temporary verification state", error))?;
    validate()?;
    let observed = open_baseline(&baseline, 0)?;
    if !same_identity(&observed, &current)? || read_baseline(&mut current)? != prior.bytes {
        return Err(changed());
    }
    rename_baseline(temp.as_file(), &baseline)
        .map_err(|error| phase("replace verification state", error))?;
    temp.disable_cleanup(true);
    Ok(())
}

fn lock_replacement(file: &File) -> io::Result<()> {
    // SAFETY: Win32 LockFile accepts a live handle and permits locks beyond EOF. The byte lies outside any valid baseline.
    let result = unsafe { LockFile(file.as_raw_handle(), BASELINE_LIMIT as u32, 0, 1, 0) };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn workspace_directory(directories: &[File]) -> io::Result<&File> {
    directories
        .last()
        .ok_or_else(|| io::Error::other("missing verification workspace handle"))
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "prior verification baseline changed",
    )
}

fn open_baseline(path: &Path, extra_share_modes: u32) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE | extra_share_modes)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected regular verification baseline",
        ));
    }
    Ok(file)
}

fn read_baseline(file: &mut File) -> io::Result<Vec<u8>> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(BASELINE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > BASELINE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "verification baseline exceeds capture limit",
        ));
    }
    Ok(bytes)
}

fn same_identity(left: &File, right: &File) -> io::Result<bool> {
    let left = identity(left)?;
    let right = identity(right)?;
    Ok(left.VolumeSerialNumber == right.VolumeSerialNumber
        && left.FileId.Identifier == right.FileId.Identifier)
}

fn identity(file: &File) -> io::Result<FILE_ID_INFO> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: FileIdInfo writes one FILE_ID_INFO into the live, aligned Win32 output buffer.
    let result = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(info)
    }
}

fn phase(operation: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{operation}: {error}"))
}

fn rename_baseline(source: &File, destination: &Path) -> io::Result<()> {
    let path: Vec<u16> = destination.as_os_str().encode_wide().chain([0]).collect();
    let name_bytes =
        u32::try_from((path.len() - 1) * size_of::<u16>()).map_err(io::Error::other)?;
    let name_offset = offset_of!(FILE_RENAME_INFO, FileName);
    let required = name_offset + path.len() * size_of::<u16>();
    let buffer_bytes = u32::try_from(required).map_err(io::Error::other)?;
    let mut buffer = vec![0usize; required.div_ceil(size_of::<usize>())];
    let storage = buffer.as_mut_ptr().cast::<u8>();
    let info = storage.cast::<FILE_RENAME_INFO>();

    // SAFETY: FileRenameInfoEx reads the aligned Win32 SDK header and the trailing NUL-terminated
    // UTF-16 destination. RootDirectory is NULL for the absolute Win32 path. The source handle
    // and buffer stay live across the call.
    let result = unsafe {
        (*info).Anonymous.Flags = FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn writer_lock_preserves_reads_of_the_published_bytes() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(BASELINE);
        let bytes = include_bytes!("../tests/fixtures/one.stdout");
        fs::write(&path, bytes)?;
        let locked = open_baseline(&path, 0)?;
        lock_replacement(&locked)?;
        assert_eq!(fs::read(&path)?, bytes);
        assert!(lock_replacement(&open_baseline(&path, 0)?).is_err());
        Ok(())
    }
}
