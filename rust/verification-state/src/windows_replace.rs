use crate::windows_publication::open_workspace;
use crate::{validate_baseline, verification_state_bytes};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::mem::{offset_of, size_of};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Foundation::{GENERIC_WRITE, HANDLE};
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
    let bytes = verification_state_bytes(input)?;
    validate_baseline(&bytes)?;
    let (workspace, directories) = open_workspace(root)?;
    let directory = workspace_directory(&directories)?;
    if !same_identity(directory, workspace_directory(&prior.directories)?)? {
        return Err(changed());
    }
    let baseline = workspace.join(BASELINE);
    let mut current = open_baseline(&baseline, 0)?;
    lock_replacement(&current)?;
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
        })?;
    temp.write_all(&bytes)?;
    let observed = open_baseline(&baseline, 0)?;
    if !same_identity(&observed, &current)? || read_baseline(&mut current)? != prior.bytes {
        return Err(changed());
    }
    rename_baseline(temp.as_file(), directory)?;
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

#[repr(C)]
struct RenameBasename {
    flags: u32,
    directory: HANDLE,
    name_bytes: u32,
    name: [u16; BASELINE.len() + 1],
}

const _: () = assert!(offset_of!(RenameBasename, name) == offset_of!(FILE_RENAME_INFO, FileName));

fn rename_baseline(source: &File, directory: &File) -> io::Result<()> {
    let mut info = RenameBasename {
        flags: FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS,
        directory: directory.as_raw_handle(),
        name_bytes: (BASELINE.len() * size_of::<u16>()) as u32,
        name: [0; BASELINE.len() + 1],
    };
    for (unit, byte) in info.name.iter_mut().zip(BASELINE.bytes()) {
        *unit = u16::from(byte);
    }
    // SAFETY: Win32 FileRenameInfoEx reads the aligned FILE_RENAME_INFO header and UTF-16 basename; both handles stay live during the call.
    let result = unsafe {
        SetFileInformationByHandle(
            source.as_raw_handle(),
            FileRenameInfoEx,
            std::ptr::from_ref(&info).cast(),
            size_of::<RenameBasename>() as u32,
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
