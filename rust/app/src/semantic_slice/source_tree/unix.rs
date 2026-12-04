use std::fs::File;
use std::io;
use std::path::{Component, Path};

use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, fstat, open, openat, statat};

use super::{Entry, debit};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::DIRECTORY);

pub(super) struct Directory(OwnedFd);

impl Directory {
    pub(super) fn root(path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let mut directory = Self(open("/", DIRECTORY, Mode::empty())?);
        for component in path.components() {
            match component {
                Component::RootDir | Component::CurDir => (),
                Component::Normal(name) => {
                    directory = Self(openat(&directory.0, name, DIRECTORY, Mode::empty())?);
                }
                _ => return Err(io::Error::other("expected an ordinary semantic root path")),
            }
        }
        Ok(directory)
    }

    pub(super) fn child(&self, name: &str) -> io::Result<Self> {
        Ok(Self(openat(&self.0, name, DIRECTORY, Mode::empty())?))
    }

    pub(super) fn entry(&self, name: &str) -> io::Result<Entry> {
        let stat = statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => Entry::File,
            FileType::Directory => Entry::Directory,
            FileType::Symlink => Entry::Linked,
            _ => Entry::Other,
        })
    }

    pub(super) fn names(&self, remaining: &mut usize) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in Dir::read_from(&self.0)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            debit(remaining)?;
            names.push(name.to_str().map_err(io::Error::other)?.to_owned());
        }
        Ok(names)
    }

    pub(super) fn file(&self, name: &str) -> io::Result<File> {
        let file = openat(
            &self.0,
            name,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?;
        if FileType::from_raw_mode(fstat(&file)?.st_mode) != FileType::RegularFile {
            return Err(io::Error::other("expected regular semantic file"));
        }
        Ok(File::from(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::symlink;

    #[test]
    fn opened_semantic_ancestor_cannot_be_redirected() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().canonicalize()?;
        let semantic = root.join("semantic");
        let replacement = root.join("replacement");
        fs::create_dir(&semantic)?;
        fs::create_dir(&replacement)?;
        fs::write(semantic.join("source.sem"), "original")?;
        fs::write(replacement.join("source.sem"), "outside")?;
        let directory = Directory::root(&root)?.child("semantic")?;

        fs::rename(&semantic, root.join("previous"))?;
        symlink(&replacement, &semantic)?;
        assert!(Directory::root(&root)?.child("semantic").is_err());
        let mut contents = String::new();
        directory
            .file("source.sem")?
            .read_to_string(&mut contents)?;
        assert_eq!(contents, "original");
        Ok(())
    }
}
