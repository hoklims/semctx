use std::fs::File;
use std::io::{self, Read};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, Prefix};
use std::ptr::{null, null_mut};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
};
use windows_sys::Win32::Foundation::{
    HANDLE, INVALID_HANDLE_VALUE, NTSTATUS, OBJ_CASE_INSENSITIVE, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_REPARSE_POINT_ENCOUNTERED, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_TYPE_DISK, GetDriveTypeW,
    GetFileInformationByHandle, GetFileType, QueryDosDeviceW, SYNCHRONIZE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

struct Directory(File);

#[derive(Debug)]
pub enum Refusal {
    Component,
    NotOrdinary,
    Reparse,
    Native(NTSTATUS),
    Io(io::Error),
    OverLimit,
    Changed,
}

enum Opened {
    File(File),
    Missing,
}

enum Kind {
    Directory,
    Regular,
}

impl Directory {
    fn from_drive(drive: u8) -> Result<Self, Refusal> {
        if !drive.is_ascii_alphabetic() {
            return Err(Refusal::Component);
        }
        let drive = u16::from(drive.to_ascii_uppercase());
        let device = [drive, u16::from(b':'), 0];
        let mut target = [0; 1024];
        if unsafe { QueryDosDeviceW(device.as_ptr(), target.as_mut_ptr(), target.len() as u32) }
            == 0
        {
            return Err(Refusal::Io(io::Error::last_os_error()));
        }
        let end = target
            .iter()
            .position(|&part| part == 0)
            .ok_or(Refusal::NotOrdinary)?;
        let mut target = String::from_utf16(&target[..end]).map_err(|_| Refusal::NotOrdinary)?;
        let volume = target
            .strip_prefix(r"\Device\HarddiskVolume")
            .ok_or(Refusal::NotOrdinary)?;
        if volume.is_empty() || !volume.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(Refusal::NotOrdinary);
        }
        let ordinary_root = [drive, u16::from(b':'), u16::from(b'\\'), 0];
        if unsafe { GetDriveTypeW(ordinary_root.as_ptr()) } != DRIVE_FIXED {
            return Err(Refusal::NotOrdinary);
        }
        target.push('\\');
        match open(null_mut(), &target, Kind::Directory)? {
            Opened::File(file) => Ok(Self(file)),
            Opened::Missing => Err(Refusal::NotOrdinary),
        }
    }

    fn directory(&self, name: &str) -> Result<Option<Self>, Refusal> {
        match self.open(name, Kind::Directory)? {
            Opened::File(file) => Ok(Some(Self(file))),
            Opened::Missing => Ok(None),
        }
    }

    fn open(&self, name: &str, kind: Kind) -> Result<Opened, Refusal> {
        open(self.0.as_raw_handle(), name, kind)
    }
}

fn open(parent: HANDLE, name: &str, kind: Kind) -> Result<Opened, Refusal> {
    let mut wide = name.encode_utf16().collect::<Vec<_>>();
    let length = u16::try_from(wide.len() * size_of::<u16>()).map_err(|_| Refusal::Component)?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent,
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let (access, kind_flag, sharing) = match kind {
        Kind::Directory => (
            FILE_TRAVERSE,
            FILE_DIRECTORY_FILE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        ),
        Kind::Regular => (FILE_READ_DATA, FILE_NON_DIRECTORY_FILE, FILE_SHARE_READ),
    };
    let mut result = null_mut();
    let mut status_block = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtCreateFile(
            &mut result,
            access | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attributes,
            &mut status_block,
            null(),
            0,
            sharing,
            FILE_OPEN,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT | kind_flag,
            null(),
            0,
        )
    };
    match status {
        STATUS_OBJECT_NAME_NOT_FOUND => return Ok(Opened::Missing),
        STATUS_REPARSE_POINT_ENCOUNTERED => return Err(Refusal::Reparse),
        status if status < 0 => return Err(Refusal::Native(status)),
        _ if result.is_null() || result == INVALID_HANDLE_VALUE => {
            return Err(Refusal::NotOrdinary);
        }
        _ => {}
    }
    let file = unsafe { File::from_raw_handle(result) };
    require_kind(&file, &kind)?;
    Ok(Opened::File(file))
}

fn require_kind(handle: &File, kind: &Kind) -> Result<(), Refusal> {
    let metadata = handle.metadata().map_err(Refusal::Io)?;
    let correct_kind = match kind {
        Kind::Directory => metadata.is_dir(),
        Kind::Regular => metadata.is_file(),
    };
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Refusal::Reparse);
    }
    if !correct_kind || unsafe { GetFileType(handle.as_raw_handle()) } != FILE_TYPE_DISK {
        return Err(Refusal::NotOrdinary);
    }
    Ok(())
}

fn ordinary_component(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 255
        || name.ends_with(['.', ' '])
        || !name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-' | b' '))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_lowercase();
    !matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        && ![b"com", b"lpt"].iter().any(|prefix| {
            stem.as_bytes()
                .strip_prefix(prefix.as_slice())
                .is_some_and(|suffix| matches!(suffix, [b'1'..=b'9']))
        })
}

struct Capture {
    dirs: Vec<Directory>,
    file: Option<File>,
}

impl Capture {
    fn open(path: &RelativeRead<'_>) -> Result<Self, Refusal> {
        let mut dirs = vec![Directory::from_drive(path.drive)?];
        for &name in &path.root {
            let next = dirs
                .last()
                .ok_or(Refusal::NotOrdinary)?
                .directory(name)?
                .ok_or(Refusal::NotOrdinary)?;
            dirs.push(next);
        }
        for &name in path.directories {
            let Some(next) = dirs.last().ok_or(Refusal::NotOrdinary)?.directory(name)? else {
                return Ok(Self { dirs, file: None });
            };
            dirs.push(next);
        }
        let file = match dirs
            .last()
            .ok_or(Refusal::NotOrdinary)?
            .open(path.name, Kind::Regular)?
        {
            Opened::File(file) => Some(file),
            Opened::Missing => None,
        };
        Ok(Self { dirs, file })
    }

    fn identities(&self) -> Result<Vec<(u64, [u8; 16])>, Refusal> {
        self.dirs
            .iter()
            .map(|directory| identity(&directory.0, false))
            .chain(self.file.iter().map(|file| identity(file, true)))
            .collect()
    }

    fn bytes(&self, limit: u64) -> Result<Option<Vec<u8>>, Refusal> {
        let Some(file) = &self.file else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take(limit.checked_add(1).ok_or(Refusal::OverLimit)?)
            .read_to_end(&mut bytes)
            .map_err(Refusal::Io)?;
        if bytes.len() as u64 > limit {
            return Err(Refusal::OverLimit);
        }
        Ok(Some(bytes))
    }
}

fn identity(file: &File, regular: bool) -> Result<(u64, [u8; 16]), Refusal> {
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(Refusal::Io(io::Error::last_os_error()));
    }
    if information.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Refusal::Reparse);
    }
    if regular && information.nNumberOfLinks != 1 {
        return Err(Refusal::NotOrdinary);
    }
    let mut id = FILE_ID_INFO::default();
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(Refusal::Io(io::Error::last_os_error()));
    }
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}

struct RelativeRead<'a> {
    drive: u8,
    root: Vec<&'a str>,
    directories: &'a [&'a str],
    name: &'a str,
}

impl<'a> RelativeRead<'a> {
    fn new(root: &'a Path, directories: &'a [&'a str], name: &'a str) -> Result<Self, Refusal> {
        let mut components = root.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(Refusal::Component);
        };
        let Prefix::Disk(drive) = prefix.kind() else {
            return Err(Refusal::Component);
        };
        if components.next() != Some(Component::RootDir) {
            return Err(Refusal::Component);
        }
        let root = components
            .map(|part| match part {
                Component::Normal(name) => name.to_str().filter(|name| ordinary_component(name)),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .ok_or(Refusal::Component)?;
        if root.is_empty()
            || !directories
                .iter()
                .copied()
                .chain([name])
                .all(ordinary_component)
        {
            return Err(Refusal::Component);
        }
        Ok(Self {
            drive,
            root,
            directories,
            name,
        })
    }
}

pub fn read_bounded(
    root: &Path,
    directories: &[&str],
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, Refusal> {
    let path = RelativeRead::new(root, directories, name)?;
    let before = Capture::open(&path)?;
    let identities = before.identities()?;
    let bytes = before.bytes(limit)?;
    let after = Capture::open(&path)?;
    if after.identities()? != identities
        || after.bytes(limit)? != bytes
        || before.identities()? != identities
    {
        return Err(Refusal::Changed);
    }
    Ok(bytes)
}
