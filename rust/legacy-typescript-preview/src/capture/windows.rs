#[cfg(feature = "windows-v8-capture-witness")]
pub(super) mod flat_dependencies;

#[cfg(feature = "windows-pinned-package-observation-witness")]
pub(super) mod pinned_package;

use super::Entry;
use std::fs::{File, Metadata, OpenOptions, symlink_metadata};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub(super) struct Directory {
    path: PathBuf,
    _directory: File,
    _ancestors: Vec<File>,
}

#[cfg(feature = "windows-observation-witness")]
pub struct WindowsStatusRoot {
    path: PathBuf,
    _initial: File,
    _root: Directory,
    _workspace: Directory,
    _configuration: File,
    database: Option<File>,
}

#[cfg(feature = "windows-observation-witness")]
impl WindowsStatusRoot {
    pub fn open(root: &Path) -> io::Result<Self> {
        if root != Path::new(".")
            && (!root.is_absolute()
                || !matches!(root.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
                || !ordinary_components(root))
        {
            return Err(invalid_path());
        }
        let initial = open_directory(root)?;
        let absolute = std::path::absolute(root)?;
        let (path, directory) = open_root(&absolute)?;
        if directory_id(&initial)? != directory_id(&directory._directory)? {
            return Err(invalid_path());
        }
        let workspace = directory.child(".semctx")?;
        let configuration = workspace.read_file("config.json")?;
        let database = match workspace.read_file("semctx.db") {
            Ok(database) => Some(database),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            _initial: initial,
            _root: directory,
            _workspace: workspace,
            _configuration: configuration,
            database,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn has_database(&self) -> bool {
        self.database.is_some()
    }
}

#[cfg(any(
    feature = "windows-observation-witness",
    feature = "windows-v8-capture-witness"
))]
fn directory_id(file: &File) -> io::Result<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut information = FILE_ID_INFO::default();
    let result = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut information).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        information.VolumeSerialNumber,
        information.FileId.Identifier,
    ))
}

#[cfg(all(test, feature = "windows-v8-publication-preview"))]
pub(super) fn require_literal_topology_drive(root: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, QueryDosDeviceW};

    const DRIVE_FIXED: u32 = 3;
    let Some(Component::Prefix(prefix)) = root.components().next() else {
        return Err(invalid_path());
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        return Err(invalid_path());
    };
    if !root.is_absolute() || !drive.is_ascii_alphabetic() {
        return Err(invalid_path());
    }
    let letter = u16::from(drive.to_ascii_uppercase());
    let device = [letter, u16::from(b':'), 0];
    let mut target = [0; 1024];
    let length =
        unsafe { QueryDosDeviceW(device.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    let target = &target[..length as usize];
    let target = target
        .split(|&part| part == 0)
        .next()
        .ok_or_else(invalid_path)?;
    let target = String::from_utf16(target).map_err(|_| invalid_path())?;
    let ordinary_volume = target
        .strip_prefix(r"\Device\HarddiskVolume")
        .is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        });
    let drive_root = [letter, u16::from(b':'), u16::from(b'\\'), 0];
    if !ordinary_volume || unsafe { GetDriveTypeW(drive_root.as_ptr()) } != DRIVE_FIXED {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows physical topology requires an ordinary fixed volume",
        ));
    }
    Ok(())
}

#[cfg(all(test, feature = "windows-v8-publication-preview"))]
pub(super) fn topology_short_alias(root: &Path) -> io::Result<Option<PathBuf>> {
    use std::{
        ffi::OsString,
        os::windows::ffi::{OsStrExt, OsStringExt},
    };
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

    let input: Vec<_> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut output = vec![0; input.len()];
    let length =
        unsafe { GetShortPathNameW(input.as_ptr(), output.as_mut_ptr(), output.len() as u32) };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize >= output.len() {
        return Err(io::Error::other(
            "Windows short path exceeded the input budget",
        ));
    }
    let alias = PathBuf::from(OsString::from_wide(&output[..length as usize]));
    let root_text = root.to_str().ok_or_else(invalid_path)?;
    let alias_text = alias.to_str().ok_or_else(invalid_path)?;
    Ok((!root_text.eq_ignore_ascii_case(alias_text)).then_some(alias))
}

pub(super) fn open_root(root: &Path) -> io::Result<(PathBuf, Directory)> {
    if !root.is_absolute()
        || !matches!(root.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
        || !ordinary_components(root)
    {
        return Err(invalid_path());
    }
    let absolute = std::path::absolute(root)?;
    if !ordinary_components(&absolute) || !absolute.is_absolute() {
        return Err(invalid_path());
    }

    let ancestors: Vec<_> = absolute.ancestors().skip(1).collect();
    let ancestors = ancestors
        .into_iter()
        .rev()
        .map(open_directory)
        .collect::<io::Result<Vec<_>>>()?;
    let directory = open_directory(&absolute)?;
    let canonical = absolute.canonicalize()?;
    let ordinary = ordinary_disk_path(&canonical)?;
    Ok((
        ordinary,
        Directory {
            path: canonical,
            _directory: directory,
            _ancestors: ancestors,
        },
    ))
}

impl Directory {
    #[cfg(feature = "windows-v8-capture-witness")]
    pub(super) fn identity(&self) -> io::Result<(u64, [u8; 16])> {
        directory_id(&self._directory)
    }

    pub(super) fn child(&self, name: &str) -> io::Result<Self> {
        let path = self.path.join(checked_component(name)?);
        let directory = open_directory(&path)?;
        Ok(Self {
            path,
            _directory: directory,
            _ancestors: Vec::new(),
        })
    }

    pub(super) fn entries(&self) -> io::Result<impl Iterator<Item = io::Result<String>>> {
        Ok(self.path.read_dir()?.map(|entry| {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| invalid_path())?;
            checked_component(&name)?;
            Ok(name)
        }))
    }

    pub(super) fn entry(&self, name: &str) -> io::Result<Entry> {
        symlink_metadata(self.path.join(checked_component(name)?))
            .map(|metadata| classify(&metadata))
    }

    pub(super) fn case_insensitive_file(&self, name: &str, alternate: &str) -> io::Result<bool> {
        let names = self.entries()?.collect::<io::Result<Vec<_>>>()?;
        if names.iter().any(|entry| entry == alternate) {
            return Ok(false);
        }
        Ok(self.entry(name)? == Entry::Regular
            && match self.entry(alternate) {
                Ok(kind) => kind == Entry::Regular,
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(error) => return Err(error),
            })
    }

    pub(super) fn read_file(&self, name: &str) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(checked_component(name)?))?;
        if classify(&file.metadata()?) != Entry::Regular {
            return Err(io::Error::other("expected contained regular file"));
        }
        Ok(file)
    }
}

fn open_directory(path: &Path) -> io::Result<File> {
    let directory = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if classify(&directory.metadata()?) != Entry::Directory {
        return Err(io::Error::other("expected contained ordinary directory"));
    }
    Ok(directory)
}

fn classify(metadata: &Metadata) -> Entry {
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Entry::Link
    } else if metadata.is_dir() {
        Entry::Directory
    } else if metadata.is_file() {
        Entry::Regular
    } else {
        Entry::Other
    }
}

fn ordinary_components(path: &Path) -> bool {
    if path.has_root() && !path.is_absolute() {
        return false;
    }
    path.components().all(|component| match component {
        Component::Prefix(prefix) => {
            path.is_absolute() && matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        Component::Normal(name) => name
            .to_str()
            .is_some_and(|name| checked_component(name).is_ok()),
        Component::ParentDir => false,
        Component::CurDir | Component::RootDir => true,
    })
}

fn checked_component(name: &str) -> io::Result<&str> {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
        || name.chars().any(char::is_control)
    {
        return Err(invalid_path());
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "NUL" | "PRN" | "AUX")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|number| {
                matches!(
                    number,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            });
    if reserved {
        return Err(invalid_path());
    }
    Ok(name)
}

fn ordinary_disk_path(path: &Path) -> io::Result<PathBuf> {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(invalid_path());
    };
    let drive = match prefix.kind() {
        Prefix::Disk(_) if ordinary_components(path) => return Ok(path.to_owned()),
        Prefix::VerbatimDisk(drive) => drive,
        _ => return Err(invalid_path()),
    };
    if components.next() != Some(Component::RootDir) {
        return Err(invalid_path());
    }
    let mut ordinary = PathBuf::from(format!("{}:\\", char::from(drive)));
    for component in components {
        let Component::Normal(name) = component else {
            return Err(invalid_path());
        };
        ordinary.push(checked_component(name.to_str().ok_or_else(invalid_path)?)?);
    }
    if ordinary.canonicalize()? != path {
        return Err(invalid_path());
    }
    Ok(ordinary)
}

fn invalid_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected ordinary Windows path",
    )
}

#[cfg(feature = "windows-v8-capture-witness")]
pub(super) fn require_single_link(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
        return Err(io::Error::last_os_error());
    }
    super::require(
        information.nNumberOfLinks == 1,
        "Windows V8 input has multiple links",
    )
}
