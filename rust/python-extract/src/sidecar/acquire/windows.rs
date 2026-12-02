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

pub(super) fn open_root(root: &Path) -> io::Result<(PathBuf, Directory)> {
    if !ordinary_components(root) {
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

#[cfg(test)]
mod tests {
    use super::open_root;
    use std::fs;

    #[test]
    fn retained_handles_disallow_renaming_directories_and_open_files() -> std::io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().join("windows-python");
        let source = root.join("src");
        let file = source.join("module.py");
        fs::create_dir_all(&source)?;
        fs::write(&file, "pass\n")?;

        let (_, root_handle) = open_root(&root)?;
        let source_handle = root_handle.child("src")?;
        let file_handle = source_handle.read_file("module.py")?;
        assert!(fs::rename(&root, temporary.path().join("moved")).is_err());
        assert!(fs::rename(&source, root.join("moved")).is_err());
        assert!(fs::rename(&file, source.join("moved.py")).is_err());

        drop((file_handle, source_handle, root_handle));
        fs::rename(&file, source.join("moved.py"))?;
        fs::rename(&source, root.join("moved"))?;
        fs::rename(&root, temporary.path().join("moved"))?;
        Ok(())
    }
}
