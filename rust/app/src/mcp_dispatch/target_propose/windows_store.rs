use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::mem::{offset_of, size_of};
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, Prefix};
use std::ptr::{null, null_mut};

use semctx_mcp_stdio::Cancellation;
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_ID_EXTD_DIR_INFORMATION, FILE_NON_DIRECTORY_FILE,
    FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    FileIdExtdDirectoryInformation, NtCreateFile, NtQueryDirectoryFile,
};
use windows_sys::Win32::Foundation::{
    GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, STATUS_NO_MORE_FILES,
    STATUS_OBJECT_NAME_COLLISION, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    GetDriveTypeW, GetFileInformationByHandle, QueryDosDeviceW, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use crate::report_output::{OutputParent, discard_owned_stage_entry, file_identity};

#[derive(Debug)]
pub(crate) enum Refusal {
    OutsideProfile,
    Cancelled,
    RevisionExists,
    Unavailable,
    CleanupIncomplete,
}

const LIMIT: usize = 1024 * 1024;
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const DIRECTORY_FLAGS: u32 = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;

pub(super) fn publish(
    root: &Path,
    target: &str,
    leaf: &str,
    bytes: &[u8],
    cancellation: &Cancellation,
    revalidate_inputs: impl FnOnce() -> io::Result<()>,
) -> Result<(), Refusal> {
    publish_with_cutoff(
        root,
        target,
        leaf,
        bytes,
        || cancellation.is_cancelled(),
        revalidate_inputs,
        |rename| {
            cancellation
                .publish_if_active(rename)
                .unwrap_or_else(|| Err(io::ErrorKind::Interrupted.into()))
        },
    )
}

fn publish_with_cutoff(
    root: &Path,
    target: &str,
    leaf: &str,
    bytes: &[u8],
    cancelled: impl Fn() -> bool,
    revalidate: impl FnOnce() -> io::Result<()>,
    cutoff: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> Result<(), Refusal> {
    if !ordinary(root)
        || !fixed_volume(root)
        || !target.starts_with("target.")
        || !target
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
        || target.len() > 120
        || !target
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'))
        || !leaf
            .strip_prefix('r')
            .and_then(|leaf| leaf.strip_suffix(".target.json"))
            .is_some_and(|revision| {
                revision
                    .parse::<u64>()
                    .is_ok_and(|number| number > 0 && revision == number.to_string())
            })
        || bytes.len() > LIMIT
    {
        return Err(Refusal::OutsideProfile);
    }
    let workspace = root.join(".semctx");
    let semantic = workspace.join("semantic");
    if cancelled() {
        return Err(Refusal::Cancelled);
    }
    let anchor = OutputParent::open(&workspace).map_err(|_| Refusal::OutsideProfile)?;
    let parent = anchor
        .held_directory()
        .map_err(|_| Refusal::OutsideProfile)?;
    let semantic_anchor = match semantic.symlink_metadata() {
        Ok(_) => Some(OutputParent::open(&semantic).map_err(|_| Refusal::OutsideProfile)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err(Refusal::OutsideProfile),
    };
    let targets_dir = semantic.join("targets");
    let targets_anchor = match targets_dir.symlink_metadata() {
        Ok(_) if semantic_anchor.is_some() => {
            Some(OutputParent::open(&targets_dir).map_err(|_| Refusal::OutsideProfile)?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        _ => return Err(Refusal::OutsideProfile),
    };
    let target_dir = targets_dir.join(target);
    let target_anchor = match target_dir.symlink_metadata() {
        Ok(_) if targets_anchor.is_some() => {
            Some(OutputParent::open(&target_dir).map_err(|_| Refusal::OutsideProfile)?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        _ => return Err(Refusal::OutsideProfile),
    };
    let leaf_only_names = [leaf];
    let target_names = [target, leaf];
    let first_tree_names = ["targets", target, leaf];
    let (destination_anchor, destination, names) =
        match (&semantic_anchor, &targets_anchor, &target_anchor) {
            (Some(_), Some(_), Some(target_anchor)) => {
                (target_anchor, target_dir.join(leaf), &leaf_only_names[..])
            }
            (Some(_), Some(targets_anchor), None) => {
                (targets_anchor, targets_dir.join(target), &target_names[..])
            }
            (Some(semantic_anchor), None, None) => {
                (semantic_anchor, targets_dir.clone(), &target_names[..])
            }
            _ => (&anchor, semantic, &first_tree_names[..]),
        };
    require_absent(&destination).map_err(|_| Refusal::OutsideProfile)?;

    let nonce = getrandom::u64().map_err(|_| Refusal::Unavailable)?;
    let stage_name = format!(".semctx-target-{nonce:016x}.tmp");
    let relative = format!(".semctx/{stage_name}/");
    let ignored = semctx_git_observation::git_object_output(
        root,
        &["check-ignore", "-q", "--", &relative],
        4096,
    )
    .map_err(|_| Refusal::Unavailable)?;
    if ignored.status.code() != Some(0) || !ignored.stdout.is_empty() || !ignored.stderr.is_empty()
    {
        return Err(Refusal::OutsideProfile);
    }

    let stage_path = workspace.join(&stage_name);
    if cancelled() {
        return Err(Refusal::Cancelled);
    }
    let mut stage = Stage::default();
    let mut closed = None;
    let result = (|| {
        stage.push(parent, &stage_name, true).map_err(|error| {
            io::Error::other(format!(
                "could not acquire target staging directory: {error}"
            ))
        })?;
        for (index, name) in names.iter().enumerate() {
            stage.append(name, index + 1 < names.len())?;
        }
        let file = stage
            .files
            .last_mut()
            .ok_or_else(io::Error::last_os_error)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        revalidate()?;
        anchor
            .revalidate()
            .map_err(|_| io::Error::other("target parent changed"))?;
        destination_anchor
            .revalidate()
            .map_err(|_| io::Error::other("target destination parent changed"))?;
        stage.verify(&stage_path, names, bytes)?;
        require_absent(&destination)?;
        let identities = closed.insert(stage.close_descendants()?);
        cutoff(&mut || {
            if stage.published {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            destination_anchor.rename_first_child(&stage.files[0], &destination)?;
            stage.published = true;
            Ok(())
        })?;
        if !stage.published {
            return Err(io::ErrorKind::Interrupted.into());
        }
        stage.reopen_descendants(names, identities, StageAccess::Read)?;
        stage.verify(&destination, names, bytes)?;
        require_absent(&stage_path)
    })();

    if stage.published {
        return result.map_err(|_| Refusal::Unavailable);
    }
    let acquired_stage = !stage.files.is_empty();
    let reacquire = closed.as_ref().map_or(Ok(()), |identities| {
        stage.reopen_descendants(names, identities, StageAccess::Discard)
    });
    let cleanup = stage.discard();
    if reacquire.is_err()
        || cleanup.is_err()
        || acquired_stage && require_absent(&stage_path).is_err()
    {
        return Err(Refusal::CleanupIncomplete);
    }
    let destination_exists = || {
        require_absent(&destination)
            .is_err_and(|error| error.kind() == io::ErrorKind::AlreadyExists)
    };
    match result {
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(Refusal::Cancelled),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists || destination_exists() => {
            Err(Refusal::RevisionExists)
        }
        Err(_) => Err(Refusal::Unavailable),
        Ok(()) => Err(Refusal::Cancelled),
    }
}

#[derive(Default)]
struct Stage {
    files: Vec<File>,
    published: bool,
}

impl Stage {
    fn push(&mut self, parent: &File, name: &str, directory: bool) -> io::Result<()> {
        self.files
            .push(open_relative(parent, name, directory, StageAccess::Create)?);
        Ok(())
    }

    fn append(&mut self, name: &str, directory: bool) -> io::Result<()> {
        let parent = self.files.last().ok_or_else(io::Error::last_os_error)?;
        let child = open_relative(parent, name, directory, StageAccess::Create)?;
        self.files.push(child);
        Ok(())
    }

    fn verify(&self, base: &Path, names: &[&str], bytes: &[u8]) -> io::Result<()> {
        verify_named(base, &self.files[0], true)?;
        for (index, name) in names.iter().enumerate() {
            verify_only_child(
                &self.files[index],
                &self.files[index + 1],
                name,
                index + 1 < names.len(),
            )?;
        }
        let held = self.files.last().ok_or_else(io::Error::last_os_error)?;
        let mut file_information = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(held.as_raw_handle(), &raw mut file_information) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut observed = vec![0; bytes.len() + 1];
        if file_information.nNumberOfLinks != 1
            || held.seek_read(&mut observed, 0)? != bytes.len()
            || &observed[..bytes.len()] != bytes
        {
            return Err(io::Error::other("staged proposal changed"));
        }
        Ok(())
    }

    fn close_descendants(&mut self) -> io::Result<Vec<(u64, [u8; 16])>> {
        let identities = self.files[1..]
            .iter()
            .map(file_identity)
            .collect::<io::Result<_>>()?;
        self.files.truncate(1);
        Ok(identities)
    }

    fn reopen_descendants(
        &mut self,
        names: &[&str],
        expected: &[(u64, [u8; 16])],
        access: StageAccess,
    ) -> io::Result<()> {
        for (index, (name, identity)) in names.iter().zip(expected).enumerate() {
            let parent = self.files.last().ok_or_else(io::Error::last_os_error)?;
            let child = open_relative(parent, name, index + 1 < names.len(), access)?;
            if file_identity(&child)? != *identity {
                return Err(io::Error::other(
                    "target descendant changed during publication",
                ));
            }
            self.files.push(child);
        }
        Ok(())
    }

    fn discard(&mut self) -> io::Result<()> {
        let mut first_failure = None;
        while let Some(file) = self.files.pop() {
            if let Err(error) = discard_owned_stage_entry(&file) {
                first_failure.get_or_insert(error);
            }
        }
        first_failure.map_or(Ok(()), Err)
    }
}

fn ordinary(path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|component| match component {
            Component::Prefix(prefix) => matches!(prefix.kind(), Prefix::Disk(_)),
            Component::Normal(name) => name.to_str().is_some_and(|name| {
                !name.ends_with(['.', ' ']) && !name.contains([':', '/', '\\'])
            }),
            Component::RootDir => true,
            _ => false,
        })
}

fn verify_only_child(
    parent: &File,
    child: &File,
    expected: &str,
    directory: bool,
) -> io::Result<()> {
    let child_id = file_identity(child)?;
    if child_id.0 != file_identity(parent)?.0 {
        return Err(io::Error::other("stage crossed a volume"));
    }
    let mut found = false;
    for index in 0..5 {
        let mut buffer = [0u64; 1024];
        let mut io_status = IO_STATUS_BLOCK::default();
        let status = unsafe {
            NtQueryDirectoryFile(
                parent.as_raw_handle(),
                null_mut(),
                None,
                null(),
                &mut io_status,
                buffer.as_mut_ptr().cast(),
                size_of_val(&buffer) as u32,
                FileIdExtdDirectoryInformation,
                true,
                null(),
                index == 0,
            )
        };
        if status == STATUS_NO_MORE_FILES && found {
            return Ok(());
        }
        if status != 0 {
            return Err(io::Error::other(format!(
                "directory query status {status:#x}"
            )));
        }
        let offset = offset_of!(FILE_ID_EXTD_DIR_INFORMATION, FileName);
        if !(offset..=size_of_val(&buffer)).contains(&io_status.Information) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let entry = buffer.as_ptr().cast::<FILE_ID_EXTD_DIR_INFORMATION>();
        let (next, count, attributes, id) = unsafe {
            (
                (*entry).NextEntryOffset,
                (*entry).FileNameLength as usize,
                (*entry).FileAttributes,
                (*entry).FileId.Identifier,
            )
        };
        if next != 0
            || count == 0
            || !count.is_multiple_of(2)
            || count > 510
            || offset + count > io_status.Information
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let name = unsafe {
            std::slice::from_raw_parts(
                buffer.as_ptr().cast::<u8>().add(offset).cast::<u16>(),
                count / 2,
            )
        };
        let name = String::from_utf16(name).map_err(io::Error::other)?;
        if matches!(name.as_str(), "." | "..") {
            continue;
        }
        if found
            || name != expected
            || id != child_id.1
            || attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (attributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        {
            return Err(io::Error::other("unexpected stage membership"));
        }
        found = true;
    }
    Err(io::Error::other("stage inventory bound exceeded"))
}

fn fixed_volume(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return false;
    };
    let drive = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    let device = [drive[0], drive[1], 0];
    let mut target = [0; 1024];
    if unsafe { GetDriveTypeW(drive.as_ptr()) }
        != windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED
        || unsafe { QueryDosDeviceW(device.as_ptr(), target.as_mut_ptr(), target.len() as u32) }
            == 0
    {
        return false;
    }
    let Some(end) = target.iter().position(|&part| part == 0) else {
        return false;
    };
    let Ok(target) = String::from_utf16(&target[..end]) else {
        return false;
    };
    target
        .strip_prefix(r"\Device\HarddiskVolume")
        .is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
}

fn require_absent(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
    }
}

fn verify_named(path: &Path, held: &File, directory: bool) -> io::Result<File> {
    let reopened = open_ordinary(path, directory, SHARE)?;
    if file_identity(&reopened)? != file_identity(held)? {
        return Err(io::Error::other("named stage changed"));
    }
    Ok(reopened)
}

fn open_ordinary(path: &Path, directory: bool, share: u32) -> io::Result<File> {
    let handle = OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(if directory {
            DIRECTORY_FLAGS
        } else {
            FILE_FLAG_OPEN_REPARSE_POINT
        })
        .open(path)?;
    let metadata = handle.metadata()?;
    if metadata.is_dir() != directory
        || (!directory && !metadata.is_file())
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(io::Error::other("ordinary target stage entry required"));
    }
    Ok(handle)
}

#[derive(Clone, Copy)]
enum StageAccess {
    Create,
    Read,
    Discard,
}

fn open_relative(
    parent: &File,
    name: &str,
    directory: bool,
    operation: StageAccess,
) -> io::Result<File> {
    let mut wide = name.encode_utf16().collect::<Vec<_>>();
    let length = u16::try_from(size_of_val(wide.as_slice())).map_err(io::Error::other)?;
    let unicode = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &unicode,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let (access, kind) = if directory {
        (FILE_TRAVERSE | FILE_LIST_DIRECTORY, FILE_DIRECTORY_FILE)
    } else {
        (GENERIC_READ, FILE_NON_DIRECTORY_FILE)
    };
    let (additional_access, disposition) = match operation {
        StageAccess::Create => (
            DELETE | if directory { 0 } else { GENERIC_WRITE },
            FILE_CREATE,
        ),
        StageAccess::Read => (0, FILE_OPEN),
        StageAccess::Discard => (DELETE, FILE_OPEN),
    };
    let mut handle = null_mut();
    let mut status_block = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access | FILE_READ_ATTRIBUTES | SYNCHRONIZE | additional_access,
            &attributes,
            &mut status_block,
            null(),
            0,
            FILE_SHARE_READ,
            disposition,
            FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT | kind,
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
    let file = unsafe { File::from_raw_handle(handle) };
    if !matches!(operation, StageAccess::Create)
        && file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(io::Error::other("ordinary target stage entry required"));
    }
    Ok(file)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, process::Command};

    #[test]
    fn windows_first_target_tree_refuses_a_linked_workspace() {
        let temp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let other = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let mut resolver = semctx_mcp_root::RepositoryRootResolver::new(None).unwrap();
        let root = resolver.resolve(temp.path().to_str().unwrap()).unwrap();
        std::os::windows::fs::symlink_dir(other.path(), root.join(".semctx")).unwrap();
        let refused = publish_with_cutoff(
            root,
            "target.account",
            "r1.target.json",
            b"receipt",
            || false,
            || panic!("linked parent admitted for validation"),
            |_| panic!("linked parent admitted for publication"),
        );
        assert!(
            matches!(refused, Err(Refusal::OutsideProfile)),
            "{refused:?}"
        );
        assert!(fs::read_dir(other.path()).unwrap().next().is_none());
    }

    #[test]
    fn windows_first_target_tree_cleanup_preserves_a_replaced_leaf() {
        let temp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let mut resolver = semctx_mcp_root::RepositoryRootResolver::new(None).unwrap();
        let root = resolver.resolve(temp.path().to_str().unwrap()).unwrap();
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace).unwrap();
        fs::write(root.join(".gitignore"), b".semctx/\n").unwrap();
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(["init", "-q", "--template="])
                .status()
                .unwrap()
                .success()
        );
        let replacement_path = std::cell::OnceCell::new();
        let result = publish_with_cutoff(
            root,
            "target.account",
            "r1.target.json",
            b"proposal",
            || false,
            || Ok(()),
            |_| {
                let staged = fs::read_dir(&workspace)?
                    .next()
                    .unwrap()?
                    .path()
                    .join("targets/target.account/r1.target.json");
                let former = root.join("retained-original.json");
                fs::rename(&staged, &former)?;
                fs::write(&staged, b"concurrent")?;
                replacement_path.set(staged).unwrap();
                Err(io::ErrorKind::Interrupted.into())
            },
        );
        assert!(
            matches!(result, Err(Refusal::CleanupIncomplete)),
            "{result:?}"
        );
        assert_eq!(
            fs::read(replacement_path.get().unwrap()).unwrap(),
            b"concurrent"
        );
        assert_eq!(
            fs::read(root.join("retained-original.json")).unwrap(),
            b"proposal"
        );
        assert!(!workspace.join("semantic").exists());
    }

    #[test]
    fn windows_first_target_tree_publication_cutoff() {
        let scenarios = ["cancelled", "drift", "collision", "published"];
        for (scaffold, scenario) in scenarios
            .map(|scenario| (false, scenario))
            .into_iter()
            .chain(scenarios.map(|scenario| (true, scenario)))
        {
            let temp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
            let mut resolver = semctx_mcp_root::RepositoryRootResolver::new(None).unwrap();
            let root = resolver.resolve(temp.path().to_str().unwrap()).unwrap();
            let workspace = root.join(".semctx");
            fs::create_dir(&workspace).unwrap();
            fs::write(root.join(".gitignore"), b".semctx/\n").unwrap();
            let git = Command::new("git")
                .current_dir(root)
                .args(["init", "-q", "--template="])
                .output()
                .unwrap();
            assert!(git.status.success(), "{git:?}");
            let semantic = workspace.join("semantic");
            let template = semantic.join("goals.sem");
            if scaffold {
                fs::create_dir(&semantic).unwrap();
                fs::write(&template, b"# retained template\n").unwrap();
            }
            let destination = if scaffold {
                semantic.join("targets")
            } else {
                semantic.clone()
            };
            let leaf = "r1.target.json";
            let artifact = semantic.join("targets/target.account").join(leaf);
            let bytes = br#"{"schemaVersion":1,"targetId":"target.account","revision":1}"#;
            let cancellation_after_publication = Cell::new(false);
            let result = publish_with_cutoff(
                root,
                "target.account",
                leaf,
                bytes,
                || false,
                || {
                    assert!(!destination.exists());
                    assert_eq!(fs::read_dir(&workspace)?.count(), 1 + usize::from(scaffold));
                    if scenario == "drift" {
                        return Err(io::Error::other("late input refusal"));
                    }
                    Ok(())
                },
                |rename| {
                    assert!(!destination.exists());
                    match scenario {
                        "cancelled" => return Err(io::ErrorKind::Interrupted.into()),
                        "collision" => fs::create_dir(&destination)?,
                        _ => {}
                    }
                    rename()?;
                    cancellation_after_publication.set(true);
                    Ok(())
                },
            );
            match scenario {
                "cancelled" => assert!(matches!(result, Err(Refusal::Cancelled)), "{result:?}"),
                "drift" => assert!(matches!(result, Err(Refusal::Unavailable)), "{result:?}"),
                "collision" => {
                    assert!(matches!(result, Err(Refusal::RevisionExists)), "{result:?}");
                    assert!(fs::read_dir(&destination).unwrap().next().is_none());
                }
                _ => {
                    result.unwrap();
                    assert!(cancellation_after_publication.get());
                    assert_eq!(fs::read(&artifact).unwrap(), bytes);
                }
            }
            if scaffold {
                assert_eq!(fs::read(&template).unwrap(), b"# retained template\n");
                assert_eq!(
                    destination.exists(),
                    matches!(scenario, "collision" | "published")
                );
            }
            assert_eq!(
                fs::read_dir(&workspace).unwrap().count(),
                usize::from(scaffold || matches!(scenario, "collision" | "published"))
            );
        }
    }
}
