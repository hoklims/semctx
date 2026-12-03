use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub(crate) enum PublicationError {
    Linked(PathBuf),
    Io(io::Error),
}

impl std::fmt::Display for PublicationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Linked(path) => write!(
                formatter,
                "linked .semctx entries are unsupported: {}",
                path.display()
            ),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for PublicationError {}

impl From<io::Error> for PublicationError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub(crate) fn publish(
    root: &Path,
    file_stem: &str,
    json: &str,
    markdown: &str,
) -> Result<(), PublicationError> {
    if !file_stem.strip_prefix("task_").is_some_and(|id| {
        id.len() == 8
            && id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }) || root.components().any(|entry| entry == Component::ParentDir)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected ordinary context pack identity and root",
        )
        .into());
    }
    let root = std::path::absolute(root)?;
    platform::publish(
        &root,
        &[
            (format!("{file_stem}.json"), json),
            (format!("{file_stem}.md"), markdown),
        ],
    )
}

#[cfg(all(unix, feature = "native-only"))]
pub(crate) use platform::publish_absent;
#[cfg(all(unix, feature = "native-only"))]
pub(crate) use platform::publish_absent_if;

#[cfg(all(unix, feature = "native-only"))]
pub(crate) enum AbsentPublicationError {
    Write(io::Error),
    Other(io::Error),
}

#[cfg(all(unix, feature = "native-only"))]
impl From<io::Error> for AbsentPublicationError {
    fn from(error: io::Error) -> Self {
        Self::Other(error)
    }
}

#[cfg(all(unix, feature = "native-only"))]
impl std::fmt::Display for AbsentPublicationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Write(error) | Self::Other(error) => error.fmt(formatter),
        }
    }
}

#[cfg(unix)]
mod platform {
    #[cfg(feature = "native-only")]
    use super::AbsentPublicationError;
    use super::PublicationError;
    use rustix::fd::OwnedFd;
    use rustix::fs::{
        AtFlags, FileType, Mode, OFlags, mkdirat, open, openat, renameat, statat, unlinkat,
    };
    #[cfg(feature = "native-only")]
    use rustix::fs::{fstat, linkat};
    use rustix::io::Errno;
    use std::{fs::File, io, io::Write, path::Path};

    const DIRECTORY: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NOFOLLOW);

    impl From<Errno> for PublicationError {
        fn from(error: Errno) -> Self {
            Self::Io(io::Error::from(error))
        }
    }

    pub(super) fn publish(
        root: &Path,
        contents: &[(String, &str); 2],
    ) -> Result<(), PublicationError> {
        let directory = open(root, DIRECTORY, Mode::empty())?;
        let workspace_path = root.join(".semctx");
        no_link(&directory, ".semctx", &workspace_path)?;
        let workspace = openat(&directory, ".semctx", DIRECTORY, Mode::empty())?;
        let packs_path = workspace_path.join("context-packs");
        if !no_link(&workspace, "context-packs", &packs_path)? {
            match mkdirat(&workspace, "context-packs", Mode::from_bits_truncate(0o777)) {
                Ok(()) | Err(Errno::EXIST) => (),
                Err(error) => return Err(error.into()),
            }
        }
        no_link(&workspace, "context-packs", &packs_path)?;
        let packs = openat(&workspace, "context-packs", DIRECTORY, Mode::empty())?;
        for (name, body) in contents {
            replace(&packs, &packs_path, name, body.as_bytes())?;
        }
        Ok(())
    }

    fn no_link(directory: &OwnedFd, entry: &str, path: &Path) -> Result<bool, PublicationError> {
        match statat(directory, entry, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink => {
                Err(PublicationError::Linked(path.to_owned()))
            }
            Ok(_) => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn replace(
        directory: &OwnedFd,
        absolute: &Path,
        filename: &str,
        bytes: &[u8],
    ) -> Result<(), PublicationError> {
        let target = absolute.join(filename);
        no_link(directory, filename, &target)?;
        let nonce = getrandom::u64().map_err(io::Error::other)?;
        let temporary = format!(".semctx-context-{nonce:016x}.tmp");
        let descriptor = openat(
            directory,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o644),
        )?;
        let result = (|| {
            let mut file = File::from(descriptor);
            file.write_all(bytes)?;
            drop(file);
            no_link(directory, filename, &target)?;
            renameat(directory, temporary.as_str(), directory, filename)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = unlinkat(directory, temporary.as_str(), AtFlags::empty());
        }
        result
    }
    #[cfg(feature = "native-only")]
    pub(crate) fn publish_absent(
        directory: &OwnedFd,
        filename: &str,
        bytes: &[u8],
    ) -> Result<(), AbsentPublicationError> {
        publish_absent_if(directory, filename, bytes, || Ok(()))
    }

    #[cfg(feature = "native-only")]
    pub(crate) fn publish_absent_if(
        directory: &OwnedFd,
        filename: &str,
        bytes: &[u8],
        before_publish: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), AbsentPublicationError> {
        let nonce = getrandom::u64().map_err(io::Error::other)?;
        let temporary = format!(".semctx-change-{nonce:016x}.tmp");
        let descriptor = openat(
            directory,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o644),
        )
        .map_err(io::Error::from)?;
        let file_id = fstat(&descriptor).map_err(io::Error::from)?;
        let owns_temporary = || {
            statat(directory, temporary.as_str(), AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|entry| entry.st_dev == file_id.st_dev && entry.st_ino == file_id.st_ino)
        };
        let result = (|| {
            let mut file = File::from(descriptor);
            file.write_all(bytes)
                .map_err(AbsentPublicationError::Write)?;
            if !owns_temporary() {
                return Err(io::Error::other("authored change staging entry changed").into());
            }
            before_publish()?;
            linkat(
                directory,
                temporary.as_str(),
                directory,
                filename,
                AtFlags::empty(),
            )
            .map_err(io::Error::from)?;
            Ok(())
        })();
        if owns_temporary() {
            let _ = unlinkat(directory, temporary.as_str(), AtFlags::empty());
        }
        result
    }

    #[cfg(all(test, feature = "native-only"))]
    #[test]
    fn first_authored_publication_preserves_existing_destination() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = open(temp.path(), DIRECTORY, Mode::empty())?;
        let file = temp.path().join("change.account.sem");
        std::fs::write(&file, "concurrent declaration")?;
        assert!(publish_absent(&directory, "change.account.sem", b"new declaration").is_err());
        assert_eq!(std::fs::read(&file)?, b"concurrent declaration");
        assert_eq!(std::fs::read_dir(temp.path())?.count(), 1);
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use super::PublicationError;
    use std::fs::{self, File, Metadata, OpenOptions};
    use std::io::{self, Write};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Component, Path, Prefix};

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;

    pub(super) fn publish(
        root: &Path,
        contents: &[(String, &str); 2],
    ) -> Result<(), PublicationError> {
        if !ordinary(root) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected ordinary local repository path",
            )
            .into());
        }
        let workspace = root.join(".semctx");
        let ancestors: Vec<_> = workspace.ancestors().collect();
        let _anchors = ancestors
            .into_iter()
            .rev()
            .map(open_directory)
            .collect::<Result<Vec<_>, _>>()?;
        let packs = workspace.join("context-packs");
        if !no_link(&packs)? {
            match fs::create_dir(&packs) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.into()),
            }
        }
        let _packs = open_directory(&packs)?;
        for (name, body) in contents {
            let path = packs.join(name);
            no_link(&path)?;
            let mut temporary = tempfile::Builder::new()
                .prefix(".semctx-context-")
                .make_in(&packs, |path| {
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(path)
                })?;
            let metadata = temporary.as_file().metadata()?;
            if !metadata.is_file() || reparse(&metadata) {
                return Err(
                    io::Error::other("expected regular temporary context pack file").into(),
                );
            }
            temporary.write_all(body.as_bytes())?;
            no_link(&path)?;
            temporary.persist(path).map_err(|persist| persist.error)?;
        }
        Ok(())
    }

    fn ordinary(path: &Path) -> bool {
        path.is_absolute()
            && path.components().all(|component| match component {
                Component::Prefix(prefix) => {
                    matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
                }
                Component::Normal(name) => name
                    .to_str()
                    .is_some_and(|name| !name.ends_with(['.', ' ']) && !name.contains([':', '/'])),
                Component::ParentDir => false,
                _ => true,
            })
    }

    fn open_directory(path: &Path) -> Result<File, PublicationError> {
        no_link(path)?;
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = handle.metadata()?;
        if reparse(&metadata) {
            return Err(PublicationError::Linked(path.to_owned()));
        }
        if !metadata.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "expected ordinary .semctx context pack directory",
            )
            .into());
        }
        Ok(handle)
    }

    fn no_link(path: &Path) -> Result<bool, PublicationError> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if reparse(&metadata) => Err(PublicationError::Linked(path.to_owned())),
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn reparse(metadata: &Metadata) -> bool {
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    const STEM: &str = "task_1234abcd";

    #[test]
    fn creates_new_directory_and_replaces_both_artifacts() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        fs::create_dir(root.join(".semctx")).unwrap();
        publish(&root, STEM, "first JSON\n", "first Markdown\n").unwrap();
        publish(&root, STEM, "second JSON\n", "second Markdown\n").unwrap();
        let directory = root.join(".semctx/context-packs");
        assert_payload(&directory.join(format!("{STEM}.json")), "second JSON\n");
        assert_payload(&directory.join(format!("{STEM}.md")), "second Markdown\n");
        assert_eq!(fs::read_dir(directory).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_artifacts_in_publication_order() {
        for extension in ["json", "md"] {
            let root = tempfile::tempdir().unwrap();
            let root = root.path().canonicalize().unwrap();
            let directory = root.join(".semctx/context-packs");
            fs::create_dir_all(&directory).unwrap();
            let linked = directory.join(format!("{STEM}.{extension}"));
            let retained = directory.join(format!(
                "{STEM}.{}",
                if extension == "json" { "md" } else { "json" }
            ));
            let outside = root.join("independent");
            fs::write(&outside, "unchanged target").unwrap();
            fs::write(&retained, "previous output").unwrap();
            std::os::unix::fs::symlink(&outside, &linked).unwrap();
            let result = publish(&root, STEM, "new JSON", "new Markdown");
            assert!(matches!(result, Err(PublicationError::Linked(path)) if path == linked));
            let expected = if extension == "json" {
                "previous output"
            } else {
                "new JSON"
            };
            assert_payload(&retained, expected);
            assert_payload(&outside, "unchanged target");
            assert!(
                fs::symlink_metadata(linked)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(fs::read_dir(directory).unwrap().count(), 2);
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_workspace_and_pack_ancestors() {
        for component in [".semctx", ".semctx/context-packs"] {
            let root = tempfile::tempdir().unwrap();
            let root = root.path().canonicalize().unwrap();
            let outside = root.join("foreign");
            let destination = root.join(component);
            fs::create_dir(&outside).unwrap();
            fs::create_dir_all(destination.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&outside, &destination).unwrap();
            let result = publish(&root, STEM, "new JSON", "new Markdown");
            assert!(matches!(result, Err(PublicationError::Linked(path)) if path == destination));
            assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
        }
    }

    #[test]
    fn reports_markdown_rename_failure_after_json_replacement_and_removes_temporary_file() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let directory = root.join(".semctx/context-packs");
        let markdown = directory.join(format!("{STEM}.md"));
        let json = directory.join(format!("{STEM}.json"));
        fs::create_dir_all(&markdown).unwrap();
        fs::write(&json, "previous JSON").unwrap();
        let failure = publish(&root, STEM, "new JSON", "new Markdown");
        assert!(matches!(failure, Err(PublicationError::Io(_))));
        assert_payload(&json, "new JSON");
        assert!(markdown.is_dir());
        assert_eq!(fs::read_dir(directory).unwrap().count(), 2);
    }

    #[test]
    fn malformed_file_stem_does_not_create_pack_directory() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".semctx")).unwrap();
        assert!(matches!(
            publish(root.path(), "../foreign", "json", "md"),
            Err(PublicationError::Io(_))
        ));
        assert!(!root.path().join(".semctx/context-packs").exists());
    }

    fn assert_payload(path: &Path, expected: &str) {
        assert_eq!(fs::read_to_string(path).unwrap(), expected);
    }
}
