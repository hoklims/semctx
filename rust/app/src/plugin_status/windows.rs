use super::{HOSTS, HostObservation};
use std::fs::{File, OpenOptions, read_dir};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

pub(super) fn observe_hosts(
    paths: &[PathBuf],
    requested: [bool; 2],
    root: &Path,
) -> Option<[HostObservation; 2]> {
    let path_extensions = std::env::var("PATHEXT").ok()?;
    if paths.is_empty()
        || paths.len() > 16
        || path_extensions.len() > 256
        || !path_extensions.split(';').all(|extension| {
            extension.strip_prefix('.').is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
        })
    {
        return None;
    }
    let current = std::env::current_dir().ok()?;
    let executable = std::env::current_exe().ok()?;
    let system = PathBuf::from(std::env::var_os("SystemRoot")?);
    let system32 = system.join("System32");
    for directory in paths.iter().map(PathBuf::as_path).chain([
        root,
        &current,
        executable.parent()?,
        &system,
        &system32,
    ]) {
        let _directory = local_directory(directory)?;
        for (index, entry) in read_dir(directory).ok()?.enumerate() {
            if index >= 16_384 {
                return None;
            }
            let name = entry.ok()?.file_name();
            let name = name.to_str()?;
            let stem = name.split('.').next()?;
            if HOSTS
                .iter()
                .zip(requested)
                .any(|((host, _), requested)| requested && stem.eq_ignore_ascii_case(host))
            {
                return None;
            }
        }
    }
    Some(requested.map(|requested| {
        if requested {
            HostObservation::Absent
        } else {
            HostObservation::Omitted
        }
    }))
}

pub(super) fn local_repository(root: &Path) -> Option<Vec<File>> {
    let git = root.join(".git");
    let mut retained = local_directory(&git)?;
    for leaf in ["HEAD", "config"] {
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(git.join(leaf))
            .ok()?;
        let metadata = handle.metadata().ok()?;
        if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        retained.push(handle);
    }
    Some(retained)
}

fn local_directory(path: &Path) -> Option<Vec<File>> {
    let mut components = path.components();
    let Component::Prefix(prefix) = components.next()? else {
        return None;
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        return None;
    };
    if components.next() != Some(Component::RootDir)
        || !components.all(|component| {
            matches!(component, Component::Normal(name) if name.to_str().is_some_and(|name|
            !name.ends_with(['.', ' ']) && !name.contains([':', '"', '\\', '/'])
                && !name.chars().any(char::is_control)))
        })
    {
        return None;
    }
    let drive_root = [u16::from(drive), u16::from(b':'), u16::from(b'\\'), 0];
    if unsafe { GetDriveTypeW(drive_root.as_ptr()) } != DRIVE_FIXED {
        return None;
    }
    let ancestors: Vec<_> = path
        .ancestors()
        .filter(|directory| directory.has_root())
        .collect();
    ancestors
        .iter()
        .rev()
        .map(|directory| {
            let handle = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(directory)
                .ok()?;
            let metadata = handle.metadata().ok()?;
            (metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
                .then_some(handle)
        })
        .collect()
}
