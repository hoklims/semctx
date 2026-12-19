use std::fs::File;
use std::io::Read;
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
    HANDLE, INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, STATUS_OBJECT_NAME_NOT_FOUND,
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

#[cfg(feature = "windows-change-open-preview")]
fn query_drive_link(drive: u16, target: &mut [u16]) -> Result<(), Refusal> {
    use std::os::windows::io::OwnedHandle;
    use windows_sys::Wdk::Storage::FileSystem::{
        NtOpenSymbolicLinkObject, NtQuerySymbolicLinkObject,
    };

    const SYMBOLIC_LINK_QUERY: u32 = 1;
    let mut name = [
        b'\\' as u16,
        b'?' as u16,
        b'?' as u16,
        b'\\' as u16,
        drive,
        b':' as u16,
    ];
    let length = size_of_val(&name) as u16;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: null_mut(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let mut raw = null_mut();
    let result = unsafe { NtOpenSymbolicLinkObject(&mut raw, SYMBOLIC_LINK_QUERY, &attributes) };
    if result < 0 || raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(unavailable(
            "NtOpenSymbolicLinkObject",
            "drive",
            Some(result as u32),
        ));
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut link = UNICODE_STRING {
        Length: 0,
        MaximumLength: (size_of_val(target) - size_of::<u16>()) as u16,
        Buffer: target.as_mut_ptr(),
    };
    let result =
        unsafe { NtQuerySymbolicLinkObject(handle.as_raw_handle(), &mut link, null_mut()) };
    if result < 0 {
        return Err(unavailable(
            "NtQuerySymbolicLinkObject",
            "drive",
            Some(result as u32),
        ));
    }
    let bytes = usize::from(link.Length);
    let units = bytes / size_of::<u16>();
    if bytes == 0
        || bytes % size_of::<u16>() != 0
        || units >= target.len()
        || target[..units].contains(&0)
    {
        return Err(Refusal::NotOrdinary);
    }
    target[units] = 0;
    Ok(())
}

struct Directory(File);

#[derive(Debug)]
pub enum Refusal {
    Component,
    NotOrdinary,
    Reparse,
    Unavailable,
    OverLimit,
    Changed,
}

fn unavailable(operation: &str, component: &str, status: Option<u32>) -> Refusal {
    #[cfg(feature = "windows-change-open-admission-witness")]
    if matches!(
        std::env::var("SEMCTX_CHANGE_OPEN_PROOF_TRACE").as_deref(),
        Ok("1")
    ) {
        let leaf = component.escape_debug().take(64).collect::<String>();
        eprintln!("Windows anchored read {operation} {leaf:?} code {status:08x?}");
    }
    #[cfg(not(feature = "windows-change-open-admission-witness"))]
    let _ = (operation, component, status);
    Refusal::Unavailable
}

fn last_os_code() -> Option<u32> {
    std::io::Error::last_os_error()
        .raw_os_error()
        .map(|code| code as u32)
}

enum Opened {
    File(File),
    Missing,
}

enum Kind {
    Directory,
    Regular,
}

#[derive(Clone, Copy)]
enum DriveQuery {
    Win32,
    #[cfg(feature = "windows-change-open-preview")]
    DriveLinkOnAccessDenied,
}

impl Directory {
    fn from_drive(drive: u8, query: DriveQuery) -> Result<Self, Refusal> {
        if !drive.is_ascii_alphabetic() {
            return Err(Refusal::Component);
        }
        let drive = u16::from(drive.to_ascii_uppercase());
        let device = [drive, u16::from(b':'), 0];
        let mut target = [0; 1024];
        if unsafe { QueryDosDeviceW(device.as_ptr(), target.as_mut_ptr(), target.len() as u32) }
            == 0
        {
            let code = last_os_code();
            #[cfg(feature = "windows-change-open-preview")]
            if matches!(query, DriveQuery::DriveLinkOnAccessDenied)
                && code == Some(windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED)
            {
                query_drive_link(drive, &mut target)?;
            } else {
                return Err(unavailable("QueryDosDeviceW", "drive", code));
            }
            #[cfg(not(feature = "windows-change-open-preview"))]
            {
                let _ = query;
                return Err(unavailable("QueryDosDeviceW", "drive", code));
            }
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
    let unicode_name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent,
        ObjectName: &unicode_name,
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
        status if status < 0 => return Err(unavailable("NtCreateFile", name, Some(status as u32))),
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
    let metadata = handle.metadata().map_err(|error| {
        unavailable(
            "metadata",
            "held entry",
            error.raw_os_error().map(|code| code as u32),
        )
    })?;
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

pub(crate) fn ordinary_component(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 255
        || name.ends_with(['.', ' '])
        || !name.bytes().all(|byte| {
            matches!(
                byte,
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-' | b'~' | b' '
            )
        })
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
    fn open(path: &RelativeRead<'_>, query: DriveQuery) -> Result<Self, Refusal> {
        Self::open_at(path, query, None)
    }

    fn open_at(
        path: &RelativeRead<'_>,
        query: DriveQuery,
        cwd: Option<&File>,
    ) -> Result<Self, Refusal> {
        let mut dirs = path.open_root(query)?;
        if let Some(cwd) = cwd
            && identity(cwd, false)? != identity(&dirs[path.root.len()].0, false)?
        {
            return Err(Refusal::Changed);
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
            .map_err(|error| {
                unavailable(
                    "read",
                    "held leaf",
                    error.raw_os_error().map(|code| code as u32),
                )
            })?;
        if bytes.len() as u64 > limit {
            return Err(Refusal::OverLimit);
        }
        Ok(Some(bytes))
    }
}

fn identity(file: &File, regular: bool) -> Result<(u64, [u8; 16]), Refusal> {
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(unavailable(
            "GetFileInformationByHandle",
            if regular { "leaf" } else { "directory" },
            last_os_code(),
        ));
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
        return Err(unavailable(
            "FileIdInfo",
            if regular { "leaf" } else { "directory" },
            last_os_code(),
        ));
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
    fn open_root(&self, query: DriveQuery) -> Result<Vec<Directory>, Refusal> {
        let mut dirs = vec![Directory::from_drive(self.drive, query)?];
        for &name in &self.root {
            let next = dirs
                .last()
                .ok_or(Refusal::NotOrdinary)?
                .directory(name)?
                .ok_or(Refusal::NotOrdinary)?;
            dirs.push(next);
        }
        Ok(dirs)
    }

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
    read_bounded_with_drive_query(root, directories, name, limit, DriveQuery::Win32, None)
}

#[cfg(feature = "windows-change-open-preview")]
pub(crate) fn read_change_open_input(
    root: &Path,
    directories: &[&str],
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, Refusal> {
    read_bounded_with_drive_query(
        root,
        directories,
        name,
        limit,
        DriveQuery::DriveLinkOnAccessDenied,
        None,
    )
}

pub(crate) struct InheritedDirectory {
    root: std::path::PathBuf,
    held: File,
}

impl InheritedDirectory {
    pub(crate) fn open() -> Result<Self, Refusal> {
        let held = open_directory_anchor(Path::new("."))?;
        let root = std::env::current_dir().map_err(|_| Refusal::Unavailable)?;
        Ok(Self { root, held })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn read_bounded(
        &self,
        directories: &[&str],
        name: &str,
        limit: u64,
    ) -> Result<Option<Vec<u8>>, Refusal> {
        read_bounded_with_drive_query(
            &self.root,
            directories,
            name,
            limit,
            DriveQuery::Win32,
            Some(&self.held),
        )
    }
}

fn open_directory_anchor(path: &Path) -> Result<File, Refusal> {
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| Refusal::Unavailable)?;
    require_kind(&file, &Kind::Directory)?;
    Ok(file)
}

fn read_bounded_with_drive_query(
    root: &Path,
    directories: &[&str],
    name: &str,
    limit: u64,
    query: DriveQuery,
    cwd: Option<&File>,
) -> Result<Option<Vec<u8>>, Refusal> {
    let path = RelativeRead::new(root, directories, name)?;
    let capture = || match cwd {
        Some(_) => Capture::open_at(&path, query, cwd),
        None => Capture::open(&path, query),
    };
    let before = capture()?;
    let identities = before.identities()?;
    let bytes = before.bytes(limit)?;
    let after = capture()?;
    if after.identities()? != identities
        || after.bytes(limit)? != bytes
        || before.identities()? != identities
    {
        return Err(Refusal::Changed);
    }
    Ok(bytes)
}

#[cfg(any(
    feature = "sql-v2-windows-first-record-proof",
    all(target_arch = "x86_64", feature = "windows-python-markdown-read-proof"),
    feature = "windows-resume-v2-read-proof",
    feature = "windows-mcp-transition-authorization-proof",
    feature = "windows-mcp-deletion-authorization-proof",
    all(
        target_arch = "x86_64",
        any(
            feature = "windows-change-close-verification-proof",
            feature = "windows-mcp-target-propose-proof",
            feature = "windows-rust-ordinary-first-record-preview",
            feature = "windows-sql-verify-output-preview"
        )
    )
))]
pub(crate) struct HeldRegular {
    capture: Capture,
    identities: Vec<(u64, [u8; 16])>,
}

#[cfg(any(
    feature = "sql-v2-windows-first-record-proof",
    all(target_arch = "x86_64", feature = "windows-python-markdown-read-proof"),
    feature = "windows-resume-v2-read-proof",
    feature = "windows-mcp-transition-authorization-proof",
    feature = "windows-mcp-deletion-authorization-proof",
    all(
        target_arch = "x86_64",
        any(
            feature = "windows-change-close-verification-proof",
            feature = "windows-mcp-target-propose-proof",
            feature = "windows-rust-ordinary-first-record-preview",
            feature = "windows-sql-verify-output-preview"
        )
    )
))]
impl HeldRegular {
    pub(crate) fn open(root: &Path, directories: &[&str], name: &str) -> Result<Self, Refusal> {
        let captured = Capture::open(
            &RelativeRead::new(root, directories, name)?,
            DriveQuery::Win32,
        )?;
        if captured.file.is_none() {
            return Err(Refusal::NotOrdinary);
        }
        let identities = captured.identities()?;
        Ok(Self {
            capture: captured,
            identities,
        })
    }

    #[cfg(all(
        target_arch = "x86_64",
        feature = "windows-rust-ordinary-first-record-preview"
    ))]
    pub(crate) fn read_bytes(&self, limit: u64) -> Result<Vec<u8>, Refusal> {
        self.capture.bytes(limit)?.ok_or(Refusal::NotOrdinary)
    }

    #[cfg(any(
        feature = "sql-v2-windows-first-record-proof",
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-markdown-read-proof"
        )
    ))]
    pub(crate) fn read_prefix(&self, len: usize) -> Result<Vec<u8>, Refusal> {
        let mut bytes = vec![0; len];
        self.capture
            .file
            .as_ref()
            .ok_or(Refusal::NotOrdinary)?
            .read_exact(&mut bytes)
            .map_err(|_| Refusal::Unavailable)?;
        Ok(bytes)
    }

    #[cfg(all(
        target_arch = "x86_64",
        feature = "windows-python-markdown-first-record-proof"
    ))]
    pub(crate) fn require_file_id(&self, expected: (u64, [u8; 16])) -> Result<(), Refusal> {
        let file = self.capture.file.as_ref().ok_or(Refusal::NotOrdinary)?;
        if identity(file, true)? != expected {
            return Err(Refusal::Changed);
        }
        Ok(())
    }

    pub(crate) fn revalidate(
        &self,
        root: &Path,
        directories: &[&str],
        name: &str,
    ) -> Result<(), Refusal> {
        let current = Self::open(root, directories, name)?;
        if current.identities != self.identities || self.capture.identities()? != self.identities {
            return Err(Refusal::Changed);
        }
        Ok(())
    }
}

#[cfg(feature = "windows-control-architecture-preview")]
pub(crate) struct HeldTarget {
    capture: Capture,
    identities: Vec<(u64, [u8; 16])>,
    snapshot: Option<(u64, i64, i64)>,
    bytes: Option<Vec<u8>>,
    cwd: Option<File>,
    limit: u64,
}

#[cfg(feature = "windows-control-architecture-preview")]
impl HeldTarget {
    pub(crate) fn open(
        root: &Path,
        directories: &[&str],
        name: &str,
        cwd: Option<&Path>,
        limit: u64,
    ) -> Result<Self, Refusal> {
        let cwd = cwd.map(open_directory_anchor).transpose()?;
        let path = RelativeRead::new(root, directories, name)?;
        let capture = Self::open_target(&path, cwd.as_ref())?;
        let identities = capture.identities()?;
        let snapshot = target_snapshot(&capture)?;
        let bytes = capture.bytes(limit)?;
        let target = Self {
            capture,
            identities,
            snapshot,
            bytes,
            cwd,
            limit,
        };
        target.revalidate(root, directories, name)?;
        Ok(target)
    }

    pub(crate) fn bytes(&self) -> Option<&[u8]> {
        self.bytes.as_deref()
    }

    pub(crate) fn revalidate(
        &self,
        root: &Path,
        directories: &[&str],
        name: &str,
    ) -> Result<(), Refusal> {
        let path = RelativeRead::new(root, directories, name)?;
        let after = Self::open_target(&path, self.cwd.as_ref())?;
        if after.identities()? != self.identities
            || target_snapshot(&after)? != self.snapshot
            || after.bytes(self.limit)? != self.bytes
            || target_snapshot(&after)? != self.snapshot
            || self.capture.identities()? != self.identities
            || target_snapshot(&self.capture)? != self.snapshot
        {
            return Err(Refusal::Changed);
        }
        Ok(())
    }

    fn open_target(path: &RelativeRead<'_>, cwd: Option<&File>) -> Result<Capture, Refusal> {
        let capture = Capture::open_at(path, DriveQuery::Win32, cwd)?;
        if capture.dirs.len() != 1 + path.root.len() + path.directories.len() {
            return Err(Refusal::NotOrdinary);
        }
        Ok(capture)
    }
}

#[cfg(feature = "windows-control-architecture-preview")]
fn target_snapshot(capture: &Capture) -> Result<Option<(u64, i64, i64)>, Refusal> {
    let Some(file) = &capture.file else {
        return Ok(None);
    };
    snapshot(file).map(Some)
}

fn snapshot(file: &File) -> Result<(u64, i64, i64), Refusal> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_BASIC_INFO, FileBasicInfo};
    let mut basic = FILE_BASIC_INFO::default();
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            std::ptr::from_mut(&mut basic).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(Refusal::Unavailable);
    }
    let metadata = file.metadata().map_err(|_| Refusal::Unavailable)?;
    if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Refusal::Reparse);
    }
    Ok((metadata.len(), basic.LastWriteTime, basic.ChangeTime))
}

#[derive(PartialEq, Eq)]
pub(crate) struct InventoryEntry {
    pub(crate) id: (u64, [u8; 16]),
    pub(crate) directory: bool,
    snapshot: (u64, i64, i64),
}

pub(crate) fn fixed_drive_identity(drive: u8) -> Result<(u64, [u8; 16]), Refusal> {
    let root = Directory::from_drive(drive, DriveQuery::Win32)?;
    identity(&root.0, false)
}

// Hold the ordinary parent chain while enumerating names. Denying delete
// sharing keeps each admitted parent in place for the caller's path lookup.
pub(crate) fn hold_inventory_entry(path: &Path) -> std::io::Result<(File, InventoryEntry)> {
    use std::{fs::OpenOptions, io, os::windows::fs::OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let directory = file.metadata()?.is_dir();
    let invalid = |e| match e {
        Refusal::Reparse | Refusal::NotOrdinary => io::ErrorKind::InvalidInput.into(),
        _ => io::Error::other("inventory observation unavailable"),
    };
    require_kind(
        &file,
        if directory {
            &Kind::Directory
        } else {
            &Kind::Regular
        },
    )
    .map_err(invalid)?;
    let entry = InventoryEntry {
        id: identity(&file, !directory).map_err(invalid)?,
        directory,
        snapshot: snapshot(&file).map_err(invalid)?,
    };
    Ok((file, entry))
}

#[cfg(feature = "windows-support-preview")]
pub(crate) struct SupportRead {
    root: std::path::PathBuf,
    raw_root: Option<File>,
    files: [Capture; 3],
    context_packs: Option<Directory>,
    config: Option<Vec<u8>>,
    limit: u64,
}

#[cfg(feature = "windows-support-preview")]
const SUPPORT_FILES: [&str; 3] = ["config.json", "semctx.db", "verification-state.json"];

#[cfg(feature = "windows-support-preview")]
impl SupportRead {
    pub(crate) fn open(root: &Path, limit: u64) -> Result<Self, Refusal> {
        use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };

        let requested = root;
        let root = std::path::absolute(root).map_err(|_| Refusal::Component)?;
        let coordinates = RelativeRead::new(&root, &[".semctx"], "config.json")?;
        let _volume = Directory::from_drive(coordinates.drive, DriveQuery::Win32)?;
        let raw_root = if requested == Path::new(".") {
            let file = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(requested)
                .map_err(|_| Refusal::Unavailable)?;
            require_kind(&file, &Kind::Directory)?;
            Some(file)
        } else if requested.is_absolute() {
            None
        } else {
            return Err(Refusal::Component);
        };
        let [config, database, baseline] = SUPPORT_FILES.map(|name| {
            Capture::open(
                &RelativeRead::new(&root, &[".semctx"], name)?,
                DriveQuery::Win32,
            )
        });
        let files = [config?, database?, baseline?];
        for file in &files {
            file.identities()?;
        }
        let context_packs = Self::check_workspace(&root, raw_root.as_ref(), &files[0])?;
        let config = files[0].bytes(limit)?;
        let observed = Self {
            root,
            raw_root,
            files,
            context_packs,
            config,
            limit,
        };
        observed.revalidate()?;
        Ok(observed)
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn config(&self) -> Option<&[u8]> {
        self.config.as_deref()
    }

    pub(crate) fn has_index(&self) -> bool {
        self.config.is_some() && self.files[1].file.is_some()
    }

    pub(crate) fn has_baseline(&self) -> bool {
        self.files[2].file.is_some()
    }

    pub(crate) fn revalidate(&self) -> Result<(), Refusal> {
        for (index, (file, name)) in self.files.iter().zip(SUPPORT_FILES).enumerate() {
            let after = Capture::open(
                &RelativeRead::new(&self.root, &[".semctx"], name)?,
                DriveQuery::Win32,
            )?;
            if after.identities()? != file.identities()? {
                return Err(Refusal::Changed);
            }
            if index == 0 {
                let current_context =
                    Self::check_workspace(&self.root, self.raw_root.as_ref(), &after)?;
                let directory_id = |entry: &Option<Directory>| {
                    entry
                        .as_ref()
                        .map(|directory| identity(&directory.0, false))
                        .transpose()
                };
                if after.bytes(self.limit)? != self.config
                    || directory_id(&current_context)? != directory_id(&self.context_packs)?
                {
                    return Err(Refusal::Changed);
                }
            }
        }
        Ok(())
    }

    fn check_workspace(
        root: &Path,
        raw_root: Option<&File>,
        capture: &Capture,
    ) -> Result<Option<Directory>, Refusal> {
        let path = RelativeRead::new(root, &[".semctx"], "config.json")?;
        let opened_root = &capture.dirs.get(path.root.len()).ok_or(Refusal::Changed)?.0;
        if let Some(raw_root) = raw_root
            && identity(opened_root, false)? != identity(raw_root, false)?
        {
            return Err(Refusal::Changed);
        }
        let Some(workspace) = capture.dirs.get(path.root.len() + 1) else {
            return Ok(None);
        };
        for leaf in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
            if !matches!(workspace.open(leaf, Kind::Regular)?, Opened::Missing) {
                return Err(Refusal::Unavailable);
            }
        }
        for leaf in ["semantic", "working"] {
            if workspace.directory(leaf)?.is_some() {
                return Err(Refusal::NotOrdinary);
            }
        }
        workspace.directory("context-packs")
    }
}

#[cfg(all(test, feature = "windows-control-architecture-preview"))]
mod held_target_tests {
    use super::*;
    use std::fs;

    #[test]
    fn distinguishes_missing_leaf_from_missing_parent() {
        let root = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let missing_parent = HeldTarget::open(root.path(), &["targets"], "sample.json", None, 1024);
        assert!(
            matches!(missing_parent, Err(Refusal::NotOrdinary)),
            "fixture {:?}: {:?}",
            root.path(),
            missing_parent.err()
        );
        let targets = root.path().join("targets");
        fs::create_dir(&targets).unwrap();
        let held = HeldTarget::open(root.path(), &["targets"], "sample.json", None, 1024).unwrap();
        assert_eq!(held.bytes(), None);
        held.revalidate(root.path(), &["targets"], "sample.json")
            .unwrap();
        fs::write(targets.join("sample.json"), b"{}").unwrap();
        assert!(matches!(
            held.revalidate(root.path(), &["targets"], "sample.json"),
            Err(Refusal::Changed)
        ));
    }

    #[test]
    fn retains_target_identity_and_excludes_other_names_for_same_file() {
        let root = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let first = root.path().join("sample.json");
        let equal = root.path().join("equal.json");
        fs::write(&first, b"{}").unwrap();
        fs::write(&equal, b"{}").unwrap();
        let held = HeldTarget::open(root.path(), &[], "sample.json", None, 1024)
            .unwrap_or_else(|error| panic!("fixture {:?}: {error:?}", root.path()));
        assert_eq!(held.bytes(), Some(b"{}".as_slice()));
        assert!(fs::write(&first, b"[]").is_err());
        assert!(fs::remove_file(&first).is_err());
        assert!(matches!(
            held.revalidate(root.path(), &[], "equal.json"),
            Err(Refusal::Changed)
        ));
        held.revalidate(root.path(), &[], "sample.json").unwrap();
        drop(held);

        fs::hard_link(&first, root.path().join("alias.json")).unwrap();
        assert!(matches!(
            HeldTarget::open(root.path(), &[], "sample.json", None, 1024),
            Err(Refusal::NotOrdinary)
        ));
    }
}

#[cfg(test)]
mod component_admission {
    use super::{Refusal, read_bounded};

    #[test]
    fn admits_a_windows_short_name_component() {
        let root = std::env::current_dir().unwrap().join("RUNNER~1");
        let read = read_bounded(&root, &[".semctx"], "config.json", 64);
        assert!(!matches!(read, Err(Refusal::Component)), "{read:?}");
    }

    #[test]
    fn reserved_punctuation_component_stays_refused() {
        let root = std::env::current_dir().unwrap().join("bad*name");
        let read = read_bounded(&root, &[".semctx"], "config.json", 64);
        assert!(matches!(read, Err(Refusal::Component)), "{read:?}");
    }
}

#[cfg(test)]
mod inherited_directory_tests {
    use super::{InheritedDirectory, Refusal, open_directory_anchor};

    #[test]
    fn inherited_directory_requires_the_named_root_even_when_the_store_is_missing() {
        let root = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let other = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let read = |held| {
            InheritedDirectory {
                root: root.path().to_owned(),
                held,
            }
            .read_bounded(&[".semctx", "feedback"], "records.json", 1024)
        };
        assert!(matches!(
            read(open_directory_anchor(root.path()).unwrap()),
            Ok(None)
        ));
        assert!(matches!(
            read(open_directory_anchor(other.path()).unwrap()),
            Err(Refusal::Changed)
        ));
    }
}

#[cfg(all(test, feature = "windows-handoff-explain-preview"))]
mod resume_readiness;

#[cfg(any(
    feature = "windows-resume-v2-read-proof",
    all(
        target_arch = "x86_64",
        any(
            feature = "native-only",
            feature = "windows-change-close-verification-proof",
            feature = "windows-mcp-target-propose-proof"
        )
    ),
    all(test, feature = "windows-handoff-explain-preview")
))]
pub(crate) mod resume_database;

#[cfg(all(target_arch = "x86_64", feature = "native-only"))]
pub(crate) struct FeedbackExport {
    journal: Capture,
    destination: Capture,
    basename: String,
}

#[cfg(all(target_arch = "x86_64", feature = "native-only"))]
impl FeedbackExport {
    pub(crate) fn open(root: &Path, output: &Path) -> Result<Self, Refusal> {
        if [root, output].into_iter().any(|path| {
            path.components()
                .collect::<std::path::PathBuf>()
                .as_os_str()
                != path.as_os_str()
        }) {
            return Err(Refusal::Component);
        }
        let journal_path = RelativeRead::new(root, &[".semctx", "feedback"], "records.json")?;
        let journal = Capture::open(&journal_path, DriveQuery::Win32)?;
        let repository = identity(&journal.dirs[journal_path.root.len()].0, false)?;
        if journal.file.is_none() {
            return Err(Refusal::NotOrdinary);
        }
        journal.identities()?;
        let basename = output
            .file_name()
            .and_then(|leaf| leaf.to_str())
            .ok_or(Refusal::Component)?;
        let destination_path =
            RelativeRead::new(output.parent().ok_or(Refusal::Component)?, &[], basename)?;
        let destination = Capture::open(&destination_path, DriveQuery::Win32)?;
        if destination.file.is_some() {
            return Err(Refusal::NotOrdinary);
        }
        let destination_ancestors = destination.identities()?;
        if destination_ancestors.contains(&repository) {
            return Err(Refusal::NotOrdinary);
        }
        Ok(Self {
            journal,
            destination,
            basename: basename.to_owned(),
        })
    }

    pub(crate) fn read(&self, limit: u64) -> Result<Vec<u8>, Refusal> {
        self.journal.bytes(limit)?.ok_or(Refusal::NotOrdinary)
    }

    pub(crate) fn revalidate(&self, root: &Path, output: &Path) -> Result<(), Refusal> {
        let current = Self::open(root, output)?;
        if current.journal.identities()? != self.journal.identities()?
            || current.destination.identities()? != self.destination.identities()?
        {
            return Err(Refusal::Changed);
        }
        Ok(())
    }

    pub(crate) fn publish(self, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write;

        self.publish_with(|file| file.write_all(bytes))
    }

    fn publish_with(
        self,
        write: impl FnOnce(&mut File) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        use std::io;
        use windows_sys::Wdk::Storage::FileSystem::FILE_CREATE;
        use windows_sys::Win32::Foundation::{GENERIC_WRITE, STATUS_OBJECT_NAME_COLLISION};
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
        };

        let parent = &self
            .destination
            .dirs
            .last()
            .ok_or_else(|| io::Error::other("output parent unavailable"))?
            .0;
        let mut name: Vec<_> = self.basename.encode_utf16().collect();
        let length = u16::try_from(size_of_val(name.as_slice())).map_err(io::Error::other)?;
        let name = UNICODE_STRING {
            Length: length,
            MaximumLength: length,
            Buffer: name.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.as_raw_handle(),
            ObjectName: &name,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: null(),
            SecurityQualityOfService: null(),
        };
        let mut handle = null_mut();
        let mut status_block = IO_STATUS_BLOCK::default();
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                GENERIC_WRITE | SYNCHRONIZE | DELETE,
                &attributes,
                &mut status_block,
                null(),
                0,
                FILE_SHARE_READ,
                FILE_CREATE,
                FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT | FILE_NON_DIRECTORY_FILE,
                null(),
                0,
            )
        };
        if status == STATUS_OBJECT_NAME_COLLISION {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if status < 0 || handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::other(format!(
                "NtCreateFile status 0x{:08x}",
                status as u32
            )));
        }
        let mut file = unsafe { File::from_raw_handle(handle) };
        if let Err(error) = write(&mut file) {
            let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
            let removed = unsafe {
                SetFileInformationByHandle(
                    file.as_raw_handle(),
                    FileDispositionInfo,
                    (&raw const disposition).cast(),
                    size_of_val(&disposition) as u32,
                )
            };
            if removed == 0 {
                return Err(io::Error::other(format!(
                    "{error}; could not remove partial export: {}",
                    io::Error::last_os_error()
                )));
            }
            return Err(error);
        }
        Ok(())
    }
}

/// Unified Windows repository-root admission policy (shared by `control handoff`,
/// `control plan`, and `control target-propose`).
///
/// Admits an absolute ordinary disk path (`Disk` / `VerbatimDisk`) — including
/// case-variant or 8.3 short-name spellings of the same directory — only when:
/// 1. The path is absolute with no `..` traversal components and no `FILE_ATTRIBUTE_REPARSE_POINT`
///    (junction or directory symlink) on the root or any ancestor.
/// 2. Opening both the supplied path and its canonical path without following
///    reparse points confirms the exact same `(dwVolumeSerialNumber, nFileIndex)`
///    directory identity with a non-zero file index.
///
/// Always returns the canonical spelling so downstream observations and writes
/// operate on one deterministic repository root.
pub(crate) fn admitted_repository_root(root: &Path) -> Option<std::path::PathBuf> {
    if !root.is_absolute() || !crate::readiness::ordinary_path(root) {
        return None;
    }
    let canonical = semctx_index_publication::canonical_repository_path(root).ok()?;
    if !ordinary_directory(root)? {
        return None;
    }
    if directory_identity(root)? != directory_identity(&canonical)? {
        return None;
    }
    Some(canonical)
}

fn directory_identity(path: &Path) -> Option<(u32, u64)> {
    let file = open_directory_anchor(path).ok()?;
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return None;
    }
    if information.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return None;
    }
    let index =
        (u64::from(information.nFileIndexHigh) << 32) | u64::from(information.nFileIndexLow);
    if index == 0 {
        return None;
    }
    Some((information.dwVolumeSerialNumber, index))
}

fn ordinary_directory(root: &Path) -> Option<bool> {
    if root
        .components()
        .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
        || root
            .as_os_str()
            .to_str()
            .is_some_and(|raw| raw.split(['\\', '/']).any(|segment| segment == ".."))
    {
        return Some(false);
    }
    let mut saw_directory = false;
    for prefix in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if prefix.as_os_str().is_empty() {
            continue;
        }
        let metadata = std::fs::symlink_metadata(prefix).ok()?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !metadata.is_dir() {
            return Some(false);
        }
        saw_directory = true;
    }
    Some(saw_directory)
}

#[cfg(all(test, target_arch = "x86_64", feature = "native-only"))]
#[test]
fn feedback_export_holds_the_journal_and_output_ancestors() {
    let scratch = tempfile::tempdir().unwrap();
    let fixture = semctx_index_publication::canonical_repository_path(scratch.path()).unwrap();
    let root = fixture.join("repo");
    let store = root.join(".semctx").join("feedback");
    let ancestor = fixture.join("external");
    let directory = ancestor.join("reports");
    let output = directory.join("report.json");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    let records = store.join("records.json");
    std::fs::write(&records, b"journal").unwrap();
    let captured = FeedbackExport::open(&root, &output)
        .unwrap_or_else(|error| panic!("fixture {fixture:?}: {error:?}"));
    let moved = root.join("moved");
    assert!(std::fs::rename(&ancestor, &moved).is_err());
    assert!(directory.is_dir());
    assert!(std::fs::write(&records, b"modified").is_err());
    captured.revalidate(&root, &output).unwrap();
    std::fs::write(&output, b"incumbent").unwrap();
    assert_eq!(
        captured.publish(b"forbidden").unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists,
    );
    assert_eq!(std::fs::read(&output).unwrap(), b"incumbent");
    std::fs::remove_file(&output).unwrap();
    let captured = FeedbackExport::open(&root, &output).unwrap();
    captured.revalidate(&root, &output).unwrap();
    captured.publish(b"expected").unwrap();
    assert_eq!(std::fs::read(output).unwrap(), b"expected");
    assert_eq!(std::fs::read(records).unwrap(), b"journal");
    assert!(!moved.exists());
}

#[cfg(all(test, target_arch = "x86_64", feature = "native-only"))]
#[test]
fn feedback_export_removes_only_the_created_output_on_write_failure() {
    use std::io::{self, Write};

    let scratch = tempfile::tempdir().unwrap();
    let fixture = semctx_index_publication::canonical_repository_path(scratch.path()).unwrap();
    let root = fixture.join("repo");
    let store = root.join(".semctx").join("feedback");
    let external = fixture.join("external");
    let output = external.join("report.json");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::create_dir(&external).unwrap();
    std::fs::write(store.join("records.json"), b"journal").unwrap();
    let neighbor = external.join("neighbor.json");
    std::fs::write(&neighbor, b"neighbor").unwrap();

    let captured = FeedbackExport::open(&root, &output)
        .unwrap_or_else(|error| panic!("fixture {fixture:?}: {error:?}"));
    captured.revalidate(&root, &output).unwrap();
    let error = captured
        .publish_with(|file| {
            file.write_all(b"partial output")?;
            Err(io::Error::other("injected write failure"))
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "injected write failure");
    assert_eq!(
        std::fs::symlink_metadata(&output).unwrap_err().kind(),
        io::ErrorKind::NotFound,
    );
    assert_eq!(std::fs::read(&neighbor).unwrap(), b"neighbor");
    assert_eq!(
        std::fs::read(store.join("records.json")).unwrap(),
        b"journal"
    );

    let captured = FeedbackExport::open(&root, &output).unwrap();
    captured.revalidate(&root, &output).unwrap();
    std::fs::write(&output, b"late incumbent").unwrap();
    let error = captured
        .publish_with(|_| panic!("write attempted after a create collision"))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&output).unwrap(), b"late incumbent");
}

#[cfg(all(test, target_arch = "x86_64", feature = "native-only"))]
#[test]
fn repository_root_keeps_another_spelling_of_the_same_directory() {
    let scratch = tempfile::tempdir().unwrap();
    let canonical = semctx_index_publication::canonical_repository_path(scratch.path()).unwrap();
    assert_eq!(
        admitted_repository_root(&canonical),
        Some(canonical.clone())
    );
    let name = canonical
        .file_name()
        .and_then(|name| name.to_str())
        .expect("directory name");
    let mut alias_name = String::new();
    let mut flipped = false;
    for character in name.chars() {
        if !flipped && character.is_ascii_alphabetic() {
            alias_name.push(if character.is_ascii_lowercase() {
                character.to_ascii_uppercase()
            } else {
                character.to_ascii_lowercase()
            });
            flipped = true;
        } else {
            alias_name.push(character);
        }
    }
    assert!(flipped, "{name}");
    let mut alias = canonical.clone();
    alias.pop();
    alias.push(alias_name);
    assert_ne!(alias, canonical);
    assert_eq!(admitted_repository_root(&alias), Some(canonical));
}

#[cfg(all(test, target_arch = "x86_64", feature = "native-only"))]
#[test]
fn repository_root_refuses_a_junction() {
    let scratch = tempfile::tempdir().unwrap();
    let target = scratch.path().join("target");
    let link = scratch.path().join("link");
    std::fs::create_dir(&target).unwrap();
    let created = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    assert!(admitted_repository_root(&link).is_none());
    let canonical = semctx_index_publication::canonical_repository_path(&target).unwrap();
    assert_eq!(admitted_repository_root(&canonical), Some(canonical));
}

#[cfg(all(test, target_arch = "x86_64", feature = "native-only"))]
#[test]
fn repository_root_policy_matrix_refuses_ancestors_traversal_and_relative_paths() {
    let scratch = tempfile::tempdir().unwrap();
    let canonical_scratch =
        semctx_index_publication::canonical_repository_path(scratch.path()).unwrap();
    let target = canonical_scratch.join("target");
    let nested = target.join("repo");
    let junction = canonical_scratch.join("junction");
    std::fs::create_dir_all(&nested).unwrap();
    let created = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&junction)
        .arg(&target)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");

    // Child directory reached through a junction ancestor must be refused.
    assert!(admitted_repository_root(&junction.join("repo")).is_none());
    // Parent traversal segments must be refused.
    assert!(admitted_repository_root(&nested.join("..").join("repo")).is_none());
    // Trailing `.` from `cwd.join(".")` / `std::path::absolute(".")` resolves cleanly to canonical.
    assert_eq!(
        admitted_repository_root(&nested.join(".")),
        Some(nested.clone())
    );
    // Relative paths must be refused.
    assert!(admitted_repository_root(Path::new(".")).is_none());
    assert!(admitted_repository_root(Path::new("repo")).is_none());
    // Direct canonical path is admitted.
    assert_eq!(admitted_repository_root(&nested), Some(nested));
}
