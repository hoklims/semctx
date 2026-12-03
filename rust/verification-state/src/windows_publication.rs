use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;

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
    let mut temporary = tempfile::Builder::new()
        .prefix(".verification-state-")
        .tempfile_in(&workspace)?;
    temporary.write_all(&bytes)?;
    validate(temporary.path())?;
    temporary
        .persist_noclobber(workspace.join("verification-state.json"))
        .map(|_| ())
        .map_err(|error| error.error)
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
