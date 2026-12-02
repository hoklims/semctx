use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};

use super::{Entry, debit};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;

pub(super) struct Directory {
    path: PathBuf,
    _handle: File,
    _ancestors: Vec<File>,
}

impl Directory {
    pub(super) fn root(path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        if !path.is_absolute()
            || !path.components().all(|component| match component {
                Component::Prefix(prefix) => {
                    matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
                }
                Component::Normal(name) => name.to_str().is_some_and(ordinary_component),
                Component::RootDir | Component::CurDir => true,
                Component::ParentDir => false,
            })
        {
            return Err(io::Error::other("expected an ordinary semantic root path"));
        }
        let ancestors: Vec<_> = path
            .ancestors()
            .skip(1)
            .filter(|path| path.has_root())
            .collect();
        let ancestors = ancestors
            .into_iter()
            .rev()
            .map(open_directory)
            .collect::<io::Result<Vec<_>>>()?;
        let handle = open_directory(&path)?;
        Ok(Self {
            path,
            _handle: handle,
            _ancestors: ancestors,
        })
    }

    pub(super) fn child(&self, name: &str) -> io::Result<Self> {
        let path = self.path.join(name);
        let handle = open_directory(&path)?;
        Ok(Self {
            path,
            _handle: handle,
            _ancestors: Vec::new(),
        })
    }

    pub(super) fn entry(&self, name: &str) -> io::Result<Entry> {
        Ok(classify(&fs::symlink_metadata(self.path.join(name))?))
    }

    pub(super) fn names(&self, remaining: &mut usize) -> io::Result<Vec<String>> {
        self.path
            .read_dir()?
            .map(|entry| {
                let entry = entry?;
                debit(remaining)?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| io::Error::other("expected UTF-8 semantic entry"))?;
                if !ordinary_component(&name) {
                    return Err(io::Error::other("expected ordinary semantic entry path"));
                }
                Ok(name)
            })
            .collect()
    }

    pub(super) fn file(&self, name: &str) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))?;
        if classify(&file.metadata()?) != Entry::File {
            return Err(io::Error::other("expected regular semantic file"));
        }
        Ok(file)
    }
}

fn open_directory(path: &Path) -> io::Result<File> {
    let handle = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if classify(&handle.metadata()?) != Entry::Directory {
        return Err(io::Error::other("expected ordinary semantic directory"));
    }
    Ok(handle)
}

fn classify(metadata: &Metadata) -> Entry {
    if metadata.file_type().is_symlink() {
        Entry::Linked
    } else if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Entry::Reparse
    } else if metadata.is_file() {
        Entry::File
    } else if metadata.is_dir() {
        Entry::Directory
    } else {
        Entry::Other
    }
}

fn ordinary_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "NUL" | "PRN" | "AUX")
        && !stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|number| {
                matches!(
                    number,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opened_semantic_ancestors_cannot_be_replaced() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().canonicalize()?;
        let parent = root.join("parent");
        let semantic = parent.join("semantic");
        fs::create_dir_all(&semantic)?;
        let root_handle = Directory::root(&parent)?;
        let semantic_handle = root_handle.child("semantic")?;

        assert!(fs::rename(&parent, root.join("moved-parent")).is_err());
        assert!(fs::rename(&semantic, parent.join("moved-semantic")).is_err());
        drop((semantic_handle, root_handle));
        fs::rename(&parent, root.join("moved-parent"))?;
        Ok(())
    }
}
