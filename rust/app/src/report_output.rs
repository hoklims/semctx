use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug)]
pub(crate) enum OutputError {
    Linked(PathBuf),
    Io(io::Error),
}

impl From<io::Error> for OutputError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn unsupported_path() -> OutputError {
    OutputError::Io(io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected an ordinary report destination",
    ))
}

pub(crate) fn absolute(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut resolved = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(component.as_os_str());
        }
    }
    Ok(resolved)
}

pub(crate) fn replace(root: &Path, destination: &Path, contents: &[u8]) -> Result<(), OutputError> {
    if !destination.is_absolute()
        || destination
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err(unsupported_path());
    }
    platform::replace(&absolute(root)?, destination, contents)
}

#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-support-preview"))
))]
pub(crate) fn create(destination: &Path, contents: &[u8]) -> Result<(), OutputError> {
    platform::create(destination, contents)
}

#[cfg(all(
    windows,
    any(
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-mcp-target-propose-proof",
        feature = "windows-sql-verify-output-preview"
    )
))]
pub(crate) use platform::OutputParent;
#[cfg(all(unix, feature = "native-only"))]
pub(crate) fn create_at(
    directory: &rustix::fd::OwnedFd,
    destination: &Path,
    contents: &[u8],
) -> Result<(), OutputError> {
    platform::create_at(directory, destination, contents)
}

#[cfg(all(windows, feature = "windows-feedback-update-preview"))]
pub(crate) use platform::INCUMBENT_LIMIT;
#[cfg(all(
    windows,
    feature = "windows-feedback-remove-preview",
    not(feature = "windows-mcp-target-propose-proof")
))]
pub(crate) use platform::discard_owned_stage_entry;
#[cfg(all(windows, feature = "windows-feedback-remove-preview"))]
pub(crate) use platform::is_incumbent_changed;
#[cfg(all(windows, feature = "windows-change-open-preview"))]
pub(crate) use platform::{OutputIdentity, hold_published};
#[cfg(all(windows, feature = "windows-mcp-target-propose-proof"))]
pub(crate) use platform::{discard_owned_stage_entry, file_identity};

#[cfg(all(unix, feature = "native-only"))]
pub(crate) use platform::{ReportIncumbent, publish_observed};

#[cfg(all(windows, feature = "native-only"))]
pub(crate) use platform::replace_checked;

#[cfg(all(unix, feature = "native-only"))]
#[derive(Debug)]
pub(crate) enum ObservedPublicationError {
    BeforePublication(OutputError),
    PublishedCleanup(io::Error),
}

#[cfg(unix)]
mod platform {
    use super::{OutputError, Path, unsupported_path};
    use rustix::fd::OwnedFd;
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, open, openat, renameat, statat, unlinkat};
    use rustix::io::Errno;
    #[cfg(feature = "native-only")]
    use std::os::fd::AsFd;
    use std::{ffi::OsStr, fs::File, io, io::Write};

    const DIRECTORY: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC);

    impl From<Errno> for OutputError {
        fn from(error: Errno) -> Self {
            io::Error::from(error).into()
        }
    }

    pub(super) fn replace(root: &Path, target: &Path, contents: &[u8]) -> Result<(), OutputError> {
        let parent = target.parent().ok_or_else(unsupported_path)?;
        let name = target.file_name().ok_or_else(unsupported_path)?;
        let directory = if let Ok(inside) = parent.strip_prefix(root) {
            let mut directory = open(root, DIRECTORY, Mode::empty())?;
            let mut resolved = root.to_path_buf();
            for entry in inside {
                resolved.push(entry);
                no_link(&directory, entry, &resolved)?;
                directory = openat(
                    &directory,
                    entry,
                    DIRECTORY | OFlags::NOFOLLOW,
                    Mode::empty(),
                )?;
            }
            directory
        } else {
            open(parent, DIRECTORY, Mode::empty())?
        };
        no_link(&directory, name, target)?;
        let (temporary, descriptor) = open_report_stage(&directory)?;
        let result = (|| {
            File::from(descriptor).write_all(contents)?;
            no_link(&directory, name, target)?;
            renameat(&directory, temporary.as_str(), &directory, name)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = unlinkat(&directory, temporary.as_str(), AtFlags::empty());
        }
        result
    }

    fn open_report_stage(directory: &OwnedFd) -> Result<(String, OwnedFd), OutputError> {
        let nonce = getrandom::u64().map_err(io::Error::other)?;
        let temporary = format!(".semctx-report-{nonce:016x}.tmp");
        let descriptor = openat(
            directory,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o644),
        )?;
        Ok((temporary, descriptor))
    }

    #[cfg(feature = "native-only")]
    pub(crate) struct ReportIncumbent {
        input: crate::anchored_local_read::RetainedInput,
        observed: rustix::fs::Stat,
    }

    #[cfg(feature = "native-only")]
    impl ReportIncumbent {
        pub(crate) fn capture(
            directory: &OwnedFd,
            name: &OsStr,
            observed: rustix::fs::Stat,
        ) -> io::Result<Self> {
            let input = crate::anchored_local_read::RetainedInput::open(directory.as_fd(), name)?;
            if !same_incumbent(&observed, &rustix::fs::fstat(input.opened_file())?) {
                return Err(destination_changed());
            }
            Ok(Self { input, observed })
        }

        fn matches(&self, directory: &OwnedFd, name: &OsStr) -> bool {
            use crate::anchored_local_read::RetainedInput;
            RetainedInput::open(directory.as_fd(), name)
                .and_then(|current| self.input.matches(current))
                .unwrap_or(false)
                && rustix::fs::fstat(self.input.opened_file())
                    .is_ok_and(|held| same_incumbent(&self.observed, &held))
        }
    }

    #[cfg(feature = "native-only")]
    fn same_incumbent(before: &rustix::fs::Stat, current: &rustix::fs::Stat) -> bool {
        before.st_mode == current.st_mode
            && before.st_nlink == current.st_nlink
            && crate::anchored_local_read::same_snapshot(before, current)
    }

    #[cfg(feature = "native-only")]
    fn destination_changed() -> io::Error {
        io::Error::other("report destination changed before publication")
    }

    #[cfg(feature = "native-only")]
    pub(crate) fn publish_observed(
        directory: &OwnedFd,
        target: &Path,
        contents: &[u8],
        incumbent: Option<&ReportIncumbent>,
        revalidate: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), super::ObservedPublicationError> {
        publish_with_cleanup(
            directory,
            target,
            contents,
            incumbent,
            revalidate,
            cleanup_observed_stage,
        )
    }

    #[cfg(feature = "native-only")]
    fn cleanup_observed_stage(
        directory: &OwnedFd,
        temporary: &str,
        staged: &rustix::fs::Stat,
    ) -> io::Result<()> {
        use crate::anchored_local_read::same_node;
        match statat(directory, temporary, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(current) if same_node(staged, &current) => {
                unlinkat(directory, temporary, AtFlags::empty()).map_err(Into::into)
            }
            Err(Errno::NOENT) => Ok(()),
            Ok(_) => Err(io::Error::other(
                "staged report entry changed and was retained",
            )),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(feature = "native-only")]
    fn publish_with_cleanup(
        directory: &OwnedFd,
        target: &Path,
        contents: &[u8],
        incumbent: Option<&ReportIncumbent>,
        revalidate: impl FnOnce() -> io::Result<()>,
        cleanup: impl FnOnce(&OwnedFd, &str, &rustix::fs::Stat) -> io::Result<()>,
    ) -> Result<(), super::ObservedPublicationError> {
        use super::ObservedPublicationError::{BeforePublication, PublishedCleanup};
        use crate::anchored_local_read::same_snapshot;
        use rustix::fs::{fstat, linkat};

        let name = target
            .file_name()
            .ok_or_else(unsupported_path)
            .map_err(BeforePublication)?;
        let (temporary, descriptor) = open_report_stage(directory).map_err(BeforePublication)?;
        let mut stage = File::from(descriptor);
        let stage_node = fstat(&stage).map_err(|error| {
            BeforePublication(
                io::Error::other(format!(
                    "could not identify report stage {temporary}: {error}"
                ))
                .into(),
            )
        })?;
        let published: Result<(), OutputError> = (|| {
            stage.write_all(contents)?;
            let staged = fstat(&stage)?;
            revalidate()?;
            let matches_incumbent = incumbent.is_some_and(|prior| prior.matches(directory, name));
            let current_stage = statat(directory, temporary.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
            if !same_snapshot(&staged, &current_stage) {
                return Err(io::Error::other("staged report changed before publication").into());
            }
            match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT) if incumbent.is_none() => linkat(
                    directory,
                    temporary.as_str(),
                    directory,
                    name,
                    AtFlags::empty(),
                )?,
                Ok(current) if FileType::from_raw_mode(current.st_mode) == FileType::Symlink => {
                    return Err(OutputError::Linked(target.to_owned()));
                }
                Ok(current)
                    if matches_incumbent
                        && incumbent
                            .is_some_and(|prior| same_incumbent(&prior.observed, &current)) =>
                {
                    renameat(directory, temporary.as_str(), directory, name)?;
                }
                _ => return Err(destination_changed().into()),
            }
            Ok(())
        })();
        match (published, cleanup(directory, &temporary, &stage_node)) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) => Err(BeforePublication(error)),
            (Ok(()), Err(error)) => Err(PublishedCleanup(error)),
            (Err(error), Err(cleanup)) => Err(BeforePublication(
                io::Error::other(format!("{error:?}; report stage cleanup failed: {cleanup}"))
                    .into(),
            )),
        }
    }

    #[cfg(all(test, feature = "native-only"))]
    #[test]
    fn distinguishes_cleanup_failure_after_report_publication() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let target = temp.path().join("report.json");
        let directory = open(temp.path(), DIRECTORY | OFlags::NOFOLLOW, Mode::empty())?;
        let result = publish_with_cleanup(
            &directory,
            &target,
            b"report",
            None,
            || Ok(()),
            |_, _, _| {
                assert_eq!(std::fs::read(&target)?, b"report");
                Err(io::ErrorKind::PermissionDenied.into())
            },
        );
        assert!(
            matches!(result, Err(super::ObservedPublicationError::PublishedCleanup(error))
            if error.kind() == io::ErrorKind::PermissionDenied)
        );
        assert_eq!(std::fs::read(target)?, b"report");
        assert_eq!(std::fs::read_dir(temp.path())?.count(), 2);
        Ok(())
    }

    #[cfg(all(test, feature = "native-only"))]
    #[test]
    fn refuses_changed_report_incumbent_after_staging() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let target = temp.path().join("report.json");
        let competitor = temp.path().join("foreign.json");
        std::fs::write(&target, b"old report")?;
        std::fs::write(&competitor, b"foreign report")?;
        let directory = open(temp.path(), DIRECTORY | OFlags::NOFOLLOW, Mode::empty())?;
        let name = target.file_name().unwrap();
        let observed = statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let incumbent = ReportIncumbent::capture(&directory, name, observed)?;
        let refused =
            publish_observed(&directory, &target, b"our report", Some(&incumbent), || {
                std::fs::rename(competitor, &target)
            });
        assert!(
            matches!(refused, Err(super::ObservedPublicationError::BeforePublication(OutputError::Io(error)))
            if error.to_string() == "report destination changed before publication")
        );
        assert_eq!(std::fs::read(&target)?, b"foreign report");
        assert_eq!(std::fs::read_dir(temp.path())?.count(), 1);
        Ok(())
    }

    #[cfg(feature = "native-only")]
    pub(super) fn create(target: &Path, contents: &[u8]) -> Result<(), OutputError> {
        let parent = target.parent().ok_or_else(unsupported_path)?;
        let mut components = parent.components();
        if components.next() != Some(std::path::Component::RootDir) {
            return Err(unsupported_path());
        }
        let nofollow = DIRECTORY | OFlags::NOFOLLOW;
        let mut directory = open("/", nofollow, Mode::empty())?;
        let mut resolved = std::path::PathBuf::from("/");
        for component in components {
            let std::path::Component::Normal(entry) = component else {
                return Err(unsupported_path());
            };
            resolved.push(entry);
            no_link(&directory, entry, &resolved)?;
            directory = openat(&directory, entry, nofollow, Mode::empty())?;
        }
        create_at(&directory, target, contents)
    }

    #[cfg(feature = "native-only")]
    pub(super) fn create_at(
        directory: &OwnedFd,
        target: &Path,
        contents: &[u8],
    ) -> Result<(), OutputError> {
        let name = target.file_name().ok_or_else(unsupported_path)?;
        no_link(directory, name, target)?;
        let descriptor = match openat(
            directory,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o666),
        ) {
            Ok(descriptor) => descriptor,
            Err(error @ Errno::EXIST) => {
                no_link(directory, name, target)?;
                return Err(error.into());
            }
            Err(error) => return Err(error.into()),
        };
        File::from(descriptor).write_all(contents)?;
        Ok(())
    }

    fn no_link(directory: &OwnedFd, entry: &OsStr, path: &Path) -> Result<(), OutputError> {
        match statat(directory, entry, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink => {
                Err(OutputError::Linked(path.to_owned()))
            }
            Ok(_) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::{OutputError, Path, unsupported_path};
    use std::fs::{self, File, Metadata, OpenOptions};
    use std::io::{self, Write};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Component, Prefix};

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;

    #[cfg(feature = "windows-support-preview")]
    pub(super) fn create(target: &Path, contents: &[u8]) -> Result<(), OutputError> {
        if !ordinary(target) || target.file_name().is_none() {
            return Err(unsupported_path());
        }
        let parent = OutputParent::open(target.parent().ok_or_else(unsupported_path)?)?;
        parent.publish(target, contents, || Ok(()))
    }

    #[cfg(any(
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    pub(crate) struct OutputIncumbent {
        file: File,
        bytes: Vec<u8>,
    }

    #[cfg(any(
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    impl OutputIncumbent {
        pub(crate) fn bytes(&self) -> &[u8] {
            &self.bytes
        }

        fn matches(&self, current: &Self) -> io::Result<bool> {
            Ok(self.bytes == current.bytes
                && file_identity(&self.file)? == file_identity(&current.file)?)
        }
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    enum Destination<'a> {
        Fresh(&'a Path),
        #[cfg(any(
            feature = "windows-mcp-change-update-proof",
            feature = "windows-mcp-change-close-proof",
            feature = "windows-feedback-remove-preview"
        ))]
        Replace(&'a Path, &'a OutputIncumbent),
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    impl Destination<'_> {
        fn path(&self) -> &Path {
            match self {
                Self::Fresh(path) => path,
                #[cfg(any(
                    feature = "windows-mcp-change-update-proof",
                    feature = "windows-mcp-change-close-proof",
                    feature = "windows-feedback-remove-preview"
                ))]
                Self::Replace(path, _) => path,
            }
        }

        fn check(&self) -> Result<(), OutputError> {
            match self {
                Self::Fresh(path) => no_existing_entry(path),
                #[cfg(any(
                    feature = "windows-mcp-change-update-proof",
                    feature = "windows-mcp-change-close-proof",
                    feature = "windows-feedback-remove-preview"
                ))]
                Self::Replace(path, prior) => {
                    let current = read_incumbent(path)?.ok_or_else(incumbent_changed)?;
                    if !prior.matches(&current)? {
                        return Err(incumbent_changed());
                    }
                    Ok(())
                }
            }
        }

        fn rename(&self, stage: &File) -> io::Result<()> {
            match self {
                Self::Fresh(path) => rename_for_first_report(stage, path),
                #[cfg(any(
                    feature = "windows-mcp-change-update-proof",
                    feature = "windows-mcp-change-close-proof",
                    feature = "windows-feedback-remove-preview"
                ))]
                Self::Replace(path, _) => {
                    self.check().map_err(|error| match error {
                        OutputError::Io(error) => error,
                        OutputError::Linked(path) => io::Error::other(format!(
                            "replacement incumbent became a link: {}",
                            path.display()
                        )),
                    })?;
                    rename_stage(
                        stage,
                        path,
                        FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS,
                    )
                }
            }
        }
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-mcp-target-propose-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    pub(crate) struct OutputParent {
        path: std::path::PathBuf,
        ancestors: Vec<File>,
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-mcp-target-propose-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    impl OutputParent {
        pub(crate) fn open(path: &Path) -> Result<Self, OutputError> {
            if !ordinary(path) {
                return Err(unsupported_path());
            }
            let mut ancestors: Vec<_> = path.ancestors().collect();
            ancestors.reverse();
            let ancestors = ancestors
                .into_iter()
                .map(open_directory)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Self {
                path: path.to_owned(),
                ancestors,
            })
        }

        #[cfg(feature = "windows-mcp-target-propose-proof")]
        pub(crate) fn held_directory(&self) -> io::Result<&File> {
            self.ancestors
                .last()
                .ok_or_else(|| io::Error::other("missing publication parent"))
        }

        #[cfg(feature = "windows-mcp-target-propose-proof")]
        pub(crate) fn rename_first_child(&self, source: &File, target: &Path) -> io::Result<()> {
            if !ordinary(target) || target.parent() != Some(self.path.as_path()) {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            }
            rename_stage(source, target, 0)
        }

        pub(crate) fn revalidate(&self) -> Result<(), OutputError> {
            let current = Self::open(&self.path)?;
            for (original, observed) in self.ancestors.iter().zip(&current.ancestors) {
                if file_identity(original)? != file_identity(observed)? {
                    return Err(io::Error::other("publication parent changed").into());
                }
            }
            Ok(())
        }
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    impl OutputParent {
        #[cfg(feature = "windows-sql-verify-output-preview")]
        pub(crate) fn same_directory(&self, other: &Self) -> Result<bool, OutputError> {
            let identity = |parent: &Self| {
                parent
                    .ancestors
                    .last()
                    .ok_or_else(unsupported_path)
                    .and_then(|file| Ok(file_identity(file)?))
            };
            Ok(identity(self)? == identity(other)?)
        }

        #[cfg(feature = "windows-sql-verify-output-preview")]
        pub(crate) fn is_within(&self, root: &Self) -> Result<bool, OutputError> {
            let drive_root = |parent: &Self| {
                parent
                    .ancestors
                    .first()
                    .ok_or_else(unsupported_path)
                    .and_then(|file| Ok(file_identity(file)?))
            };
            let output_drive = drive_root(self)?;
            let source_drive = drive_root(root)?;
            if output_drive.0 == source_drive.0 && output_drive != source_drive {
                return Err(io::Error::other("different drive roots on the same volume").into());
            }
            let root = root.ancestors.last().ok_or_else(unsupported_path)?;
            let root = file_identity(root)?;
            for ancestor in &self.ancestors {
                if file_identity(ancestor)? == root {
                    return Ok(true);
                }
            }
            Ok(false)
        }

        #[cfg(any(
            feature = "windows-support-preview",
            feature = "windows-change-open-preview",
            all(feature = "native-only", feature = "windows-semantic-handoff-preview"),
            all(target_arch = "x86_64", feature = "windows-sql-verify-output-preview")
        ))]
        pub(crate) fn publish(
            &self,
            target: &Path,
            contents: &[u8],
            validate: impl FnOnce() -> Result<(), OutputError>,
        ) -> Result<(), OutputError> {
            self.publish_inspecting(
                (None, |_| Ok(())),
                Destination::Fresh(target),
                contents,
                validate,
                |_| Ok(()),
                |publish| publish(),
            )
        }

        #[cfg(all(test, feature = "windows-change-open-preview"))]
        pub(crate) fn publish_identified(
            &self,
            target: &Path,
            contents: &[u8],
            validate: impl FnOnce() -> Result<(), OutputError>,
        ) -> Result<OutputIdentity, OutputError> {
            self.publish_identified_with_cutoff(target, contents, validate, |publish| publish())
        }

        #[cfg(feature = "windows-change-open-preview")]
        pub(crate) fn publish_identified_with_cutoff(
            &self,
            target: &Path,
            contents: &[u8],
            validate: impl FnOnce() -> Result<(), OutputError>,
            publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
        ) -> Result<OutputIdentity, OutputError> {
            self.publish_inspecting(
                (None, |_| Ok(())),
                Destination::Fresh(target),
                contents,
                validate,
                |file| Ok(file_identity(file)?),
                publish,
            )
        }

        #[cfg(feature = "windows-mcp-legacy-handoff-proof")]
        pub(crate) fn publish_from_parent_with_cutoff(
            &self,
            stage_parent: &Self,
            target: &Path,
            contents: &[u8],
            validate: impl FnOnce() -> Result<(), OutputError>,
            publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
        ) -> Result<(), OutputError> {
            if self.path.parent() != Some(stage_parent.path.as_path()) {
                return Err(unsupported_path());
            }
            self.publish_inspecting(
                (Some(stage_parent), |_| Ok(())),
                Destination::Fresh(target),
                contents,
                validate,
                |_| Ok(()),
                publish,
            )
        }

        #[cfg(feature = "windows-control-handoff-capture-proof")]
        pub(crate) fn publish_identified_with_stage_cutoff(
            &self,
            target: &Path,
            contents: &[u8],
            validate_stage: impl Fn(&Path) -> io::Result<()>,
            validate: impl FnOnce() -> Result<(), OutputError>,
            publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
        ) -> Result<OutputIdentity, OutputError> {
            self.publish_inspecting(
                (None, validate_stage),
                Destination::Fresh(target),
                contents,
                validate,
                |file| Ok(file_identity(file)?),
                publish,
            )
        }

        fn validate_target(&self, target: &Path) -> Result<(), OutputError> {
            if !ordinary(target)
                || target.parent() != Some(self.path.as_path())
                || target.file_name().is_none()
            {
                return Err(unsupported_path());
            }
            Ok(())
        }

        #[cfg(any(
            feature = "windows-mcp-change-update-proof",
            feature = "windows-mcp-change-close-proof",
            feature = "windows-feedback-remove-preview"
        ))]
        pub(crate) fn capture_incumbent(
            &self,
            target: &Path,
        ) -> Result<Option<OutputIncumbent>, OutputError> {
            self.validate_target(target)?;
            self.revalidate()?;
            read_incumbent(target)
        }

        #[cfg(feature = "windows-mcp-change-update-proof")]
        pub(crate) fn replace_from_ancestor_with_cutoff(
            &self,
            stage_parent: &Self,
            target: &Path,
            expected: Option<&OutputIncumbent>,
            contents: &[u8],
            validate: impl FnOnce() -> Result<(), OutputError>,
            publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
        ) -> Result<(), OutputError> {
            self.replace_identified_with_stage_cutoff(
                (stage_parent, |_| Ok(())),
                target,
                expected,
                contents,
                validate,
                publish,
            )
            .map(|_| ())
        }

        #[cfg(any(
            feature = "windows-mcp-change-update-proof",
            feature = "windows-mcp-change-close-proof",
            feature = "windows-feedback-remove-preview"
        ))]
        pub(crate) fn replace_identified_with_stage_cutoff(
            &self,
            stage: (&Self, impl Fn(&Path) -> io::Result<()>),
            target: &Path,
            expected: Option<&OutputIncumbent>,
            contents: &[u8],
            validate: impl FnOnce() -> Result<(), OutputError>,
            publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
        ) -> Result<OutputIdentity, OutputError> {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::LockFile;

            let (stage_parent, validate_stage) = stage;
            if self.path == stage_parent.path || !self.path.starts_with(&stage_parent.path) {
                return Err(unsupported_path());
            }
            let lock = if let Some(prior) = expected {
                let current = self
                    .capture_incumbent(target)?
                    .ok_or_else(incumbent_changed)?;
                if !prior.matches(&current)? {
                    return Err(incumbent_changed());
                }
                if unsafe {
                    LockFile(
                        current.file.as_raw_handle(),
                        INCUMBENT_LIMIT as u32,
                        0,
                        1,
                        0,
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error().into());
                }
                Some(current)
            } else {
                None
            };
            let destination = expected.map_or(Destination::Fresh(target), |prior| {
                Destination::Replace(target, prior)
            });
            let result = self.publish_inspecting(
                (Some(stage_parent), validate_stage),
                destination,
                contents,
                validate,
                |file| Ok(file_identity(file)?),
                publish,
            );
            drop(lock);
            result
        }

        #[cfg(any(
            feature = "windows-mcp-change-close-proof",
            feature = "windows-feedback-remove-preview"
        ))]
        pub(crate) fn require_published(
            &self,
            target: &Path,
            identity: OutputIdentity,
            expected: &[u8],
        ) -> Result<File, OutputError> {
            use std::io::Read;

            self.validate_target(target)?;
            self.revalidate()?;
            let held = hold_published(target, identity)?;
            let mut observed = Vec::new();
            (&held)
                .take(INCUMBENT_LIMIT + 1)
                .read_to_end(&mut observed)?;
            if observed != expected {
                return Err(incumbent_changed());
            }
            Ok(held)
        }

        #[cfg(feature = "windows-mcp-change-close-proof")]
        pub(crate) fn revalidate_incumbent(
            &self,
            target: &Path,
            expected: &OutputIncumbent,
        ) -> Result<(), OutputError> {
            let current = self
                .capture_incumbent(target)?
                .ok_or_else(incumbent_changed)?;
            if !expected.matches(&current)? {
                return Err(incumbent_changed());
            }
            Ok(())
        }

        #[cfg(feature = "windows-mcp-change-close-proof")]
        pub(crate) fn remove_incumbent(
            &self,
            target: &Path,
            expected: &OutputIncumbent,
        ) -> Result<(), OutputError> {
            use std::{mem::size_of, os::windows::io::AsRawHandle};
            use windows_sys::Win32::Storage::FileSystem::{
                DELETE, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
                FILE_DISPOSITION_INFO_EX, FileDispositionInfoEx, SetFileInformationByHandle,
            };

            self.validate_target(target)?;
            self.revalidate()?;
            let current = open_incumbent(target, DELETE)?.ok_or_else(incumbent_changed)?;
            if !expected.matches(&current)? {
                return Err(incumbent_changed());
            }
            let mut disposition = FILE_DISPOSITION_INFO_EX {
                Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
            };
            if unsafe {
                SetFileInformationByHandle(
                    current.file.as_raw_handle(),
                    FileDispositionInfoEx,
                    std::ptr::from_mut(&mut disposition).cast(),
                    size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error().into());
            }
            Ok(())
        }

        fn publish_inspecting<T>(
            &self,
            stage: (Option<&Self>, impl Fn(&Path) -> io::Result<()>),
            destination: Destination<'_>,
            contents: &[u8],
            validate: impl FnOnce() -> Result<(), OutputError>,
            inspect: impl FnOnce(&File) -> Result<T, OutputError>,
            publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
        ) -> Result<T, OutputError> {
            use windows_sys::Win32::Foundation::GENERIC_WRITE;
            use windows_sys::Win32::Storage::FileSystem::DELETE;

            let (stage_parent, validate_stage) = stage;
            self.validate_target(destination.path())?;
            self.revalidate()?;
            destination.check()?;
            if let Some(parent) = stage_parent {
                parent.revalidate()?;
            }

            let file = tempfile::Builder::new()
                .prefix(".semctx-report-")
                .rand_bytes(18)
                .suffix(".tmp")
                .disable_cleanup(true)
                .make_in(&stage_parent.unwrap_or(self).path, |path| {
                    validate_stage(path)?;
                    OpenOptions::new()
                        .write(true)
                        .access_mode(GENERIC_WRITE | DELETE)
                        .share_mode(FILE_SHARE_READ)
                        .create_new(true)
                        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(path)
                })?;
            let mut stage = CreationStage {
                file,
                published: false,
                discarded: false,
            };
            let result = (|| {
                let metadata = stage.file.as_file().metadata()?;
                if !metadata.is_file() || reparse(&metadata) {
                    return Err(unsupported_path());
                }
                let observed = inspect(stage.file.as_file())?;
                stage.file.write_all(contents)?;
                stage.file.as_file().sync_all()?;
                validate()?;
                self.revalidate()?;
                if let Some(parent) = stage_parent {
                    parent.revalidate()?;
                }
                destination.check()?;
                publish(&mut || stage.publish(&destination))?;
                if !stage.published {
                    return Err(io::Error::from(io::ErrorKind::Interrupted).into());
                }
                Ok(observed)
            })();
            if let Err(error) = &result
                && let Err(cleanup) = stage.discard()
            {
                return Err(io::Error::other(format!(
                    "publication error: {error:?}; stage cleanup failed: {cleanup}"
                ))
                .into());
            }
            result
        }
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-mcp-target-propose-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    pub(crate) type OutputIdentity = (u64, [u8; 16]);

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-mcp-target-propose-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    pub(crate) fn file_identity(file: &File) -> io::Result<OutputIdentity> {
        use std::{mem::size_of, os::windows::io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
        };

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
            return Err(io::Error::last_os_error());
        }
        Ok((id.VolumeSerialNumber, id.FileId.Identifier))
    }

    #[cfg(all(test, feature = "windows-sql-verify-output-preview"))]
    #[test]
    fn compares_held_output_ancestry_by_identity() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("repo");
        let nested = root.join("reports");
        let sibling = scratch.path().join("repo-other");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&sibling).unwrap();

        let anchored = OutputParent::open(&root).unwrap();
        assert!(anchored.is_within(&anchored).unwrap());
        let nested = OutputParent::open(&nested).unwrap();
        assert!(nested.is_within(&anchored).unwrap());
        assert!(!anchored.is_within(&nested).unwrap());
        assert!(
            !OutputParent::open(&sibling)
                .unwrap()
                .is_within(&anchored)
                .unwrap()
        );

        let canonical_root = OutputParent::open(&fs::canonicalize(root).unwrap()).unwrap();
        assert!(nested.is_within(&canonical_root).unwrap());
    }

    #[cfg(all(test, feature = "windows-control-handoff-capture-proof"))]
    #[test]
    fn windows_handoff_long_destination_keeps_exact_bytes_and_refuses_a_late_writer()
    -> io::Result<()> {
        use std::io::Read;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::MAX_PATH;

        let scratch = tempfile::tempdir()?;
        let directory = scratch
            .path()
            .join("équipe-🦀".repeat(12))
            .join("repository".repeat(10))
            .join(".semctx/working/handoffs/v2");
        fs::create_dir_all(&directory)?;
        let parent = OutputParent::open(&directory).unwrap();
        let target = directory.join(format!("{}.json", "a".repeat(64)));
        assert!(target.as_os_str().encode_wide().count() >= MAX_PATH as usize);
        let bytes = br#"{"record":"capsule"}"#;
        let identity = parent
            .publish_identified_with_stage_cutoff(
                &target,
                bytes,
                |_| Ok(()),
                || Ok(()),
                |publish| publish(),
            )
            .unwrap();
        let mut observed = Vec::new();
        hold_published(&target, identity)?.read_to_end(&mut observed)?;
        assert_eq!(observed, bytes);

        let other = directory.join(format!("{}.json", "b".repeat(64)));
        let result = parent.publish_identified_with_stage_cutoff(
            &other,
            bytes,
            |_| Ok(()),
            || Ok(()),
            |publish| {
                fs::write(&other, b"concurrent writer")?;
                publish()
            },
        );
        assert!(
            matches!(result, Err(OutputError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read(&other)?, b"concurrent writer");
        assert_eq!(fs::read(&target)?, bytes);
        assert_eq!(fs::read_dir(&directory)?.count(), 2);
        Ok(())
    }

    #[cfg(all(test, feature = "windows-control-handoff-capture-proof"))]
    #[test]
    fn windows_handoff_stage_is_checked_then_removed_on_cancellation() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let parent = OutputParent::open(scratch.path()).unwrap();
        let target = scratch.path().join("capsule.json");
        let stage = std::cell::RefCell::new(None);
        let result = parent.publish_identified_with_stage_cutoff(
            &target,
            b"capsule",
            |path| {
                assert!(!path.exists());
                assert!(stage.replace(Some(path.to_path_buf())).is_none());
                Ok(())
            },
            || {
                assert!(!target.exists());
                assert!(stage.borrow().as_ref().is_some_and(|path| path.is_file()));
                Ok(())
            },
            |_| Err(io::Error::from(io::ErrorKind::Interrupted)),
        );
        assert!(
            matches!(result, Err(OutputError::Io(error)) if error.kind() == io::ErrorKind::Interrupted)
        );
        assert_eq!(fs::read_dir(scratch.path())?.count(), 0);
        Ok(())
    }

    #[cfg(any(
        feature = "windows-change-open-preview",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    pub(crate) fn hold_published(path: &Path, expected: OutputIdentity) -> io::Result<File> {
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = handle.metadata()?;
        if !metadata.is_file() || reparse(&metadata) || file_identity(&handle)? != expected {
            return Err(io::Error::other("published declaration changed"));
        }
        Ok(handle)
    }

    #[cfg(any(
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    pub(crate) const INCUMBENT_LIMIT: u64 = 1024 * 1024;
    const FILE_RENAME_REPLACE_IF_EXISTS: u32 = 1;
    const FILE_RENAME_POSIX_SEMANTICS: u32 = 2;

    #[cfg(any(
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    fn incumbent_changed() -> OutputError {
        io::Error::other(IncumbentChanged).into()
    }

    #[cfg(any(
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    #[derive(Debug)]
    struct IncumbentChanged;

    #[cfg(any(
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    impl std::fmt::Display for IncumbentChanged {
        fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            out.write_str("replacement incumbent changed")
        }
    }

    #[cfg(any(
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    impl std::error::Error for IncumbentChanged {}

    #[cfg(feature = "windows-feedback-remove-preview")]
    pub(crate) fn is_incumbent_changed(error: &OutputError) -> bool {
        matches!(error, OutputError::Io(error) if error.get_ref().is_some_and(|inner| inner.is::<IncumbentChanged>()))
    }

    #[cfg(any(
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    fn read_incumbent(path: &Path) -> Result<Option<OutputIncumbent>, OutputError> {
        open_incumbent(path, 0)
    }

    #[cfg(any(
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview"
    ))]
    fn open_incumbent(
        path: &Path,
        extra_access: u32,
    ) -> Result<Option<OutputIncumbent>, OutputError> {
        use std::{io::Read, mem::size_of, os::windows::io::AsRawHandle};
        use windows_sys::Win32::Foundation::GENERIC_READ;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_SHARE_DELETE, FILE_STANDARD_INFO, FileStandardInfo, GetFileInformationByHandleEx,
        };

        let file = match OpenOptions::new()
            .read(true)
            .access_mode(GENERIC_READ | extra_access)
            .share_mode(if extra_access == 0 {
                FILE_SHARE_READ | FILE_SHARE_DELETE
            } else {
                FILE_SHARE_READ
            })
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let metadata = file.metadata()?;
        if reparse(&metadata) {
            return Err(OutputError::Linked(path.to_owned()));
        }
        if !metadata.is_file() || metadata.len() > INCUMBENT_LIMIT {
            return Err(unsupported_path());
        }
        let mut standard = FILE_STANDARD_INFO::default();
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStandardInfo,
                std::ptr::from_mut(&mut standard).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        if standard.NumberOfLinks != 1 {
            return Err(unsupported_path());
        }
        let mut bytes = Vec::new();
        (&file).take(INCUMBENT_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > INCUMBENT_LIMIT {
            return Err(unsupported_path());
        }
        Ok(Some(OutputIncumbent { file, bytes }))
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    fn no_existing_entry(path: &Path) -> Result<(), OutputError> {
        match fs::symlink_metadata(path) {
            Ok(entry) if reparse(&entry) => Err(OutputError::Linked(path.to_owned())),
            Ok(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists).into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    fn rename_for_first_report(file: &File, target: &Path) -> io::Result<()> {
        rename_stage(file, target, 0)
    }

    fn win32_path(target: &Path) -> io::Result<Vec<u16>> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::MAX_PATH;

        let mut wide: Vec<u16> = target.as_os_str().encode_wide().chain([0]).collect();
        // The Win32 calls need the extended spelling once the name and NUL
        // exceed MAX_PATH. Normalize separators before adding the prefix, without
        // following links or changing any component of the checked destination.
        if wide.len() > MAX_PATH as usize
            && let Some(Component::Prefix(prefix)) = target.components().next()
            && matches!(prefix.kind(), Prefix::Disk(_))
        {
            let normalized = std::path::absolute(target)?;
            if normalized != target {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            wide = r"\\?\"
                .encode_utf16()
                .chain(normalized.as_os_str().encode_wide())
                .chain([0])
                .collect();
        }
        Ok(wide)
    }

    fn rename_stage(file: &File, target: &Path, flags: u32) -> io::Result<()> {
        use std::mem::{offset_of, size_of};
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_RENAME_INFO, FileRenameInfoEx, SetFileInformationByHandle,
        };

        let wide = win32_path(target)?;
        let name_bytes =
            u32::try_from((wide.len() - 1) * size_of::<u16>()).map_err(io::Error::other)?;
        let name_offset = offset_of!(FILE_RENAME_INFO, FileName);
        let count = name_offset + wide.len() * size_of::<u16>();
        let buffer_length = u32::try_from(count).map_err(io::Error::other)?;
        let mut buffer = vec![0usize; count.div_ceil(size_of::<usize>())];
        let storage = buffer.as_mut_ptr().cast::<u8>();
        let info = storage.cast::<FILE_RENAME_INFO>();
        let result = unsafe {
            (*info).Anonymous.Flags = flags;
            (*info).RootDirectory = std::ptr::null_mut();
            (*info).FileNameLength = name_bytes;
            std::ptr::copy_nonoverlapping(
                wide.as_ptr(),
                storage.add(name_offset).cast::<u16>(),
                wide.len(),
            );
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileRenameInfoEx,
                info.cast(),
                buffer_length,
            )
        };
        if result == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    struct CreationStage {
        file: tempfile::NamedTempFile,
        published: bool,
        discarded: bool,
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    impl Drop for CreationStage {
        fn drop(&mut self) {
            let _ = self.discard();
        }
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    impl CreationStage {
        fn publish(&mut self, destination: &Destination<'_>) -> io::Result<()> {
            if self.published {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            destination.rename(self.file.as_file())?;
            self.published = true;
            Ok(())
        }

        fn discard(&mut self) -> io::Result<()> {
            if self.published || self.discarded {
                return Ok(());
            }
            discard_owned_stage_entry(self.file.as_file())?;
            self.discarded = true;
            Ok(())
        }
    }

    #[cfg(any(
        feature = "windows-support-preview",
        feature = "windows-change-open-preview",
        feature = "windows-mcp-legacy-handoff-proof",
        feature = "windows-mcp-change-update-proof",
        feature = "windows-mcp-change-close-proof",
        feature = "windows-feedback-remove-preview",
        feature = "windows-control-handoff-capture-proof",
        feature = "windows-mcp-target-propose-proof",
        feature = "windows-sql-verify-output-preview"
    ))]
    pub(crate) fn discard_owned_stage_entry(file: &File) -> io::Result<()> {
        use std::{mem::size_of, os::windows::io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
        };

        let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_mut(&mut disposition).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn replace(root: &Path, target: &Path, contents: &[u8]) -> Result<(), OutputError> {
        replace_checked(root, target, contents, || Ok(()))
    }

    pub(crate) fn replace_checked(
        root: &Path,
        target: &Path,
        contents: &[u8],
        check: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), OutputError> {
        if !ordinary(target) {
            return Err(unsupported_path());
        }
        let parent = target.parent().ok_or_else(unsupported_path)?;
        let _anchors = if let Ok(inside) = parent.strip_prefix(root) {
            let mut checked = Vec::new();
            let mut current = root.to_path_buf();
            for entry in inside {
                current.push(entry);
                checked.push(open_directory(&current)?);
            }
            checked
        } else {
            vec![open_directory(parent)?]
        };
        no_link(target)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(".semctx-report-")
            .rand_bytes(18)
            .suffix(".tmp")
            .make_in(parent, |path| {
                use windows_sys::Win32::Foundation::GENERIC_WRITE;
                use windows_sys::Win32::Storage::FileSystem::DELETE;

                OpenOptions::new()
                    .write(true)
                    .access_mode(GENERIC_WRITE | DELETE)
                    .create_new(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)
            })?;
        let entry = temporary.as_file().metadata()?;
        if !entry.is_file() || reparse(&entry) {
            return Err(unsupported_path());
        }
        temporary.write_all(contents)?;
        no_link(target)?;
        check()?;
        // MoveFileEx(MOVEFILE_REPLACE_EXISTING) returns ERROR_ACCESS_DENIED (5) when the destination is open. FileRenameInfoEx with POSIX semantics replaces it and leaves that handle on the old bytes.
        publish_over_open_reader(temporary.as_file(), temporary.path(), target)?;
        Ok(())
    }

    fn publish_over_open_reader(file: &File, source: &Path, target: &Path) -> io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, SetFileAttributesW};

        let source_wide = win32_path(source)?;
        if unsafe { SetFileAttributesW(source_wide.as_ptr(), FILE_ATTRIBUTE_NORMAL) } == 0 {
            return Err(io::Error::last_os_error());
        }
        rename_stage(
            file,
            target,
            FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS,
        )
    }

    #[test]
    fn long_report_replacement_retains_the_old_reader_and_respects_cancellation() -> io::Result<()>
    {
        use std::io::Read;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::MAX_PATH;

        let scratch = tempfile::tempdir()?;
        let parent = scratch
            .path()
            .join("répertoire".repeat(12))
            .join("repository".repeat(14));
        fs::create_dir_all(&parent)?;
        assert!(parent.as_os_str().encode_wide().count() >= MAX_PATH as usize);
        let target = parent.join("verify.json");
        fs::write(&target, b"earlier report")?;
        let mut reader = File::open(&target)?;
        replace(scratch.path(), &target, b"updated report").unwrap();
        let mut previous = Vec::new();
        reader.read_to_end(&mut previous)?;
        assert_eq!(previous, b"earlier report");
        let result = replace_checked(scratch.path(), &target, b"cancelled", || {
            Err(io::ErrorKind::Interrupted.into())
        });
        assert!(
            matches!(result, Err(OutputError::Io(e)) if e.kind() == io::ErrorKind::Interrupted)
        );
        assert_eq!(fs::read(&target)?, b"updated report");
        assert_eq!(fs::read_dir(&parent)?.count(), 1);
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

    fn open_directory(path: &Path) -> Result<File, OutputError> {
        no_link(path)?;
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let entry = handle.metadata()?;
        if reparse(&entry) {
            return Err(OutputError::Linked(path.to_owned()));
        }
        if !entry.is_dir() {
            return Err(unsupported_path());
        }
        Ok(handle)
    }

    fn no_link(path: &Path) -> Result<(), OutputError> {
        match fs::symlink_metadata(path) {
            Ok(entry) if reparse(&entry) => Err(OutputError::Linked(path.to_owned())),
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn reparse(entry: &Metadata) -> bool {
        entry.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    #[cfg(all(test, feature = "windows-support-preview"))]
    mod create_tests {
        use super::{OutputError, create};
        use std::{fs, io};

        #[test]
        fn first_report_keeps_exact_bytes_and_refuses_an_incumbent() {
            let temporary = tempfile::tempdir().unwrap();
            let target = temporary.path().join("report.json");
            let contents = "{\"detail\":\"café\"}\n".as_bytes();
            create(&target, contents).unwrap();
            assert_eq!(fs::read(&target).unwrap(), contents);
            assert!(
                matches!(create(&target, b"successor"), Err(OutputError::Io(error))
                if error.kind() == io::ErrorKind::AlreadyExists)
            );
            assert_eq!(fs::read(&target).unwrap(), contents);
            assert_eq!(fs::read_dir(temporary.path()).unwrap().count(), 1);
        }

        #[test]
        fn rename_from_owned_handle_refuses_an_existing_leaf() {
            use super::{open_directory, rename_for_first_report};
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Foundation::GENERIC_WRITE;
            use windows_sys::Win32::Storage::FileSystem::DELETE;

            let temporary = tempfile::tempdir().unwrap();
            let dir = temporary.path();
            let existing = dir.join("report.json");
            let staged = dir.join("staging.tmp");
            fs::write(&existing, b"incumbent").unwrap();
            let file = fs::OpenOptions::new()
                .access_mode(GENERIC_WRITE | DELETE)
                .write(true)
                .create_new(true)
                .open(&staged)
                .unwrap();
            let _directory = open_directory(dir).unwrap();
            let error = rename_for_first_report(&file, &existing).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{error:?}");
            assert_eq!(fs::read(&existing).unwrap(), b"incumbent");
            assert!(staged.exists());
        }

        #[test]
        fn first_target_tree_rename_preserves_descendants_and_refuses_a_directory_collision() {
            const POSIX_ONLY: u32 = 2;
            for flags in [0, POSIX_ONLY] {
                for leaf_access in ["data", "metadata", "closed"] {
                    inspect_target_tree_rename(flags, leaf_access);
                }
            }
        }

        fn inspect_target_tree_rename(flags: u32, leaf_access: &str) {
            use super::{file_identity, open_directory, rename_stage};
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
                FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };

            let temporary = tempfile::tempdir().expect("diagnostic fixture");
            let root = temporary.path();
            let _parent = open_directory(root).expect("diagnostic parent anchor");
            let stage = root.join("stage");
            let target = root.join("semantic");
            let leaf = "targets/target.account/r1.target.json";
            fs::create_dir_all(stage.join("targets/target.account")).expect("diagnostic stage");
            fs::write(stage.join(leaf), b"proposal").expect("diagnostic stage write");
            let source = fs::OpenOptions::new()
                .access_mode(DELETE | FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&stage)
                .expect("diagnostic stage handle");
            let mut leaf_options = fs::OpenOptions::new();
            if leaf_access == "metadata" {
                leaf_options.access_mode(FILE_READ_ATTRIBUTES);
            } else {
                leaf_options.read(true);
            }
            let retained = leaf_options
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(stage.join(leaf))
                .expect("diagnostic leaf handle");
            let source_id = file_identity(&source).expect("diagnostic stage identity");
            let leaf_id = file_identity(&retained).expect("diagnostic leaf identity");
            let retained = (leaf_access != "closed").then_some(retained);

            let collision = root.join("incumbent");
            fs::create_dir(&collision).expect("diagnostic collision setup");
            let incumbent =
                file_identity(&open_directory(&collision).expect("diagnostic incumbent"))
                    .expect("diagnostic incumbent identity");
            let collision_error = rename_stage(&source, &collision, flags)
                .expect_err("diagnostic no-replace collision");
            let current =
                file_identity(&open_directory(&collision).expect("diagnostic incumbent reopen"))
                    .expect("diagnostic incumbent identity reread");
            assert_eq!(current, incumbent);
            assert!(
                fs::read_dir(&collision)
                    .expect("diagnostic incumbent inventory")
                    .next()
                    .is_none()
            );

            let outcome = rename_stage(&source, &target, flags);
            eprintln!(
                "target tree rename flags={flags} leaf_access={leaf_access} collision_os={:?} rename_os={:?} renamed={}",
                collision_error.raw_os_error(),
                outcome.as_ref().err().and_then(io::Error::raw_os_error),
                outcome.is_ok()
            );
            if flags == 0 && leaf_access == "closed" {
                outcome
                    .as_ref()
                    .expect("flags-zero publication after closing the leaf");
            }
            let location = if outcome.is_ok() {
                assert!(
                    !stage.exists(),
                    "diagnostic stage remains named after rename"
                );
                target
            } else {
                assert!(!target.exists(), "diagnostic refusal created a destination");
                stage
            };
            let root_file = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&location)
                .expect("diagnostic tree reopen");
            assert_eq!(
                file_identity(&root_file).expect("diagnostic tree identity reread"),
                source_id
            );
            let reopened = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(location.join(leaf))
                .expect("diagnostic leaf reopen");
            assert_eq!(
                file_identity(&reopened).expect("diagnostic leaf identity reread"),
                leaf_id
            );
            assert_eq!(
                fs::read(location.join(leaf)).expect("diagnostic leaf bytes"),
                b"proposal"
            );
            drop(retained);
        }

        #[test]
        fn refuses_a_junction_parent_without_creating_its_target_file() {
            let temporary = tempfile::tempdir().unwrap();
            let ordinary = temporary.path().join("ordinary");
            let linked = temporary.path().join("linked");
            fs::create_dir(&ordinary).unwrap();
            let output = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&linked)
                .arg(&ordinary)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let target = linked.join("report.json");
            assert!(
                matches!(create(&target, b"report"), Err(OutputError::Linked(path)) if path == linked)
            );
            assert_eq!(fs::read_dir(&ordinary).unwrap().count(), 0);
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::{OutputError, Path, unsupported_path};

    pub(super) fn replace(_: &Path, _: &Path, _: &[u8]) -> Result<(), OutputError> {
        Err(unsupported_path())
    }
}
