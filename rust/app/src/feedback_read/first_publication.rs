use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, Stat, fstat, linkat, openat, renameat, statat, unlinkat,
};
use rustix::io::Errno;
use std::{fs::File, io::Write, os::fd::OwnedFd};

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Locked,
    LockLinked,
    StoreLinked,
    Conflict,
    Io,
    Cleanup,
    CleanupUnlink { name: String, error: Errno },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Published {
    Clean,
    CleanupIncomplete(Failure),
}

const STORE: &str = "records.json";
const LOCK: &str = "records.json.lock";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Destination {
    Absent,
    Replace,
}

pub(super) fn publish(
    directory: &OwnedFd,
    record: &[u8],
    lock_record: &[u8],
    destination: Destination,
    mut revalidate: impl FnMut() -> bool,
) -> Result<Published, Failure> {
    let mut lock = OwnedEntry::create(directory, LOCK.to_owned(), Failure::Locked)?;
    let staged = (|| {
        lock.file.write_all(lock_record).map_err(|_| Failure::Io)?;
        match destination {
            Destination::Absent => require_store_absent(directory)?,
            Destination::Replace => require_replacement(directory, revalidate())?,
        }
        let nonce = getrandom::u64().map_err(|_| Failure::Io)?;
        OwnedEntry::create(
            directory,
            format!("records.json.{nonce:016x}.tmp"),
            Failure::Conflict,
        )
    })();
    let result = match staged {
        Ok(mut stage) => {
            let publication = (|| {
                stage.file.write_all(record).map_err(|_| Failure::Io)?;
                stage.file.sync_all().map_err(|_| Failure::Io)?;
                let lock_before = fstat(&lock.file).map_err(|_| Failure::Io)?;
                let stage_before = fstat(&stage.file).map_err(|_| Failure::Io)?;
                let current = revalidate();
                match destination {
                    Destination::Absent => require_store_absent(directory)?,
                    Destination::Replace => require_replacement(directory, current)?,
                }
                if !current
                    || !lock.still_matches(&lock_before)?
                    || !stage.still_matches(&stage_before)?
                {
                    return Err(Failure::Conflict);
                }
                match destination {
                    Destination::Absent => {
                        linkat(directory, &stage.name, directory, STORE, AtFlags::empty()).map_err(
                            |error| {
                                if error == Errno::EXIST {
                                    require_store_absent(directory)
                                        .err()
                                        .unwrap_or(Failure::Conflict)
                                } else {
                                    Failure::Io
                                }
                            },
                        )?
                    }
                    Destination::Replace => renameat(directory, &stage.name, directory, STORE)
                        .map_err(|_| Failure::Io)?,
                }
                Ok(Published::Clean)
            })();
            let cleanup = if destination == Destination::Replace && publication.is_ok() {
                Ok(())
            } else {
                stage.remove()
            };
            if cleanup.is_err() {
                return finish(publication, cleanup);
            }
            publication
        }
        Err(error) => Err(error),
    };
    finish(result, lock.remove())
}

fn require_replacement(directory: &OwnedFd, revalidated: bool) -> Result<(), Failure> {
    match entry(directory, STORE)?.map(|stat| FileType::from_raw_mode(stat.st_mode)) {
        Some(FileType::Symlink) => Err(Failure::StoreLinked),
        Some(FileType::RegularFile) if revalidated => Ok(()),
        _ => Err(Failure::Conflict),
    }
}

fn require_store_absent(directory: &OwnedFd) -> Result<(), Failure> {
    match entry(directory, STORE)? {
        None => Ok(()),
        Some(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink => {
            Err(Failure::StoreLinked)
        }
        Some(_) => Err(Failure::Conflict),
    }
}

fn finish(
    result: Result<Published, Failure>,
    cleanup: Result<(), Failure>,
) -> Result<Published, Failure> {
    match (result, cleanup) {
        (result, Ok(())) => result,
        (Ok(_), Err(error)) => Ok(Published::CleanupIncomplete(error)),
        (Err(_), Err(error)) => Err(error),
    }
}

struct OwnedEntry<'a> {
    directory: &'a OwnedFd,
    name: String,
    file: File,
}

impl<'a> OwnedEntry<'a> {
    fn create(directory: &'a OwnedFd, name: String, on_exists: Failure) -> Result<Self, Failure> {
        let handle = match openat(
            directory,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::from_bits_truncate(0o666),
        ) {
            Ok(handle) => handle,
            Err(Errno::EXIST) => {
                return Err(
                    if name == LOCK
                        && entry(directory, &name)?.is_some_and(|stat| {
                            FileType::from_raw_mode(stat.st_mode) == FileType::Symlink
                        })
                    {
                        Failure::LockLinked
                    } else {
                        on_exists
                    },
                );
            }
            Err(_) => return Err(Failure::Io),
        };
        Ok(Self {
            directory,
            name,
            file: File::from(handle),
        })
    }

    fn current(&self) -> Result<bool, Failure> {
        let owned = fstat(&self.file).map_err(|_| Failure::Io)?;
        Ok(entry(self.directory, &self.name)?
            .is_some_and(|named| named.st_dev == owned.st_dev && named.st_ino == owned.st_ino))
    }

    fn still_matches(&self, before: &Stat) -> Result<bool, Failure> {
        let unchanged = |status| super::super::same_snapshot(before, status);
        let held = fstat(&self.file).map_err(|_| Failure::Io)?;
        Ok(unchanged(&held)
            && entry(self.directory, &self.name)?
                .as_ref()
                .is_some_and(unchanged))
    }

    fn remove(self) -> Result<(), Failure> {
        if !self.current()? {
            return Err(Failure::Cleanup);
        }
        unlinkat(self.directory, &self.name, AtFlags::empty()).map_err(|error| {
            Failure::CleanupUnlink {
                name: self.name,
                error,
            }
        })
    }
}

fn entry(directory: &OwnedFd, name: &str) -> Result<Option<Stat>, Failure> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(stat)),
        Err(Errno::NOENT) => Ok(None),
        Err(_) => Err(Failure::Io),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    fn directory(path: &Path) -> OwnedFd {
        rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .unwrap()
    }

    #[test]
    fn rejects_a_store_symlink_added_by_the_final_callback() {
        let root = tempfile::tempdir().unwrap();
        let held = directory(root.path());
        let published = publish(&held, b"record", b"owner\n", Destination::Absent, || {
            std::os::unix::fs::symlink("missing-target", root.path().join(STORE)).unwrap();
            false
        });
        assert_eq!(published, Err(Failure::StoreLinked));
        assert_eq!(
            std::fs::read_link(root.path().join(STORE)).unwrap(),
            Path::new("missing-target")
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn does_not_publish_when_callback_replaces_stage_or_lock() {
        for replace_lock in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let held = directory(root.path());
            let displaced = root.path().join("displaced");
            let published = publish(&held, b"record", b"owner\n", Destination::Absent, || {
                let name = if replace_lock {
                    root.path().join(LOCK)
                } else {
                    fs::read_dir(root.path())
                        .unwrap()
                        .flatten()
                        .map(|entry| entry.path())
                        .find(|path| path.extension().is_some_and(|ext| ext == "tmp"))
                        .unwrap()
                };
                fs::rename(&name, &displaced).unwrap();
                fs::write(&name, b"incumbent").unwrap();
                true
            });
            assert_eq!(published, Err(Failure::Cleanup));
            assert!(!root.path().join(STORE).exists());
            if !replace_lock {
                assert_eq!(fs::read(root.path().join(LOCK)).unwrap(), b"owner\n");
            }
        }
    }

    #[test]
    fn refuses_in_place_stage_drift_before_linking() {
        let root = tempfile::tempdir().unwrap();
        let held = directory(root.path());
        let published = publish(&held, b"record", b"owner\n", Destination::Absent, || {
            let stage = fs::read_dir(root.path())
                .unwrap()
                .flatten()
                .map(|entry| entry.path())
                .find(|path| path.extension().is_some_and(|ext| ext == "tmp"))
                .unwrap();
            fs::write(stage, b"changed content").unwrap();
            true
        });
        assert_eq!(published, Err(Failure::Conflict));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn distinguishes_cleanup_failure_after_publication() {
        assert_eq!(
            finish(Ok(Published::Clean), Err(Failure::Cleanup)),
            Ok(Published::CleanupIncomplete(Failure::Cleanup))
        );
        assert_eq!(
            finish(Err(Failure::Conflict), Err(Failure::Cleanup)),
            Err(Failure::Cleanup)
        );
    }

    #[test]
    fn held_lock_serializes_cooperating_first_publishers() {
        let root = tempfile::tempdir().unwrap();
        let held = directory(root.path());
        let published = publish(&held, b"record", b"owner\n", Destination::Absent, || {
            assert_eq!(
                publish(&held, b"rival", b"owner\n", Destination::Absent, || true),
                Err(Failure::Locked)
            );
            true
        });
        assert_eq!(published, Ok(Published::Clean));
        assert_eq!(fs::read(root.path().join(STORE)).unwrap(), b"record");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn replacement_serializes_live_and_delayed_cooperating_writers() {
        let root = tempfile::tempdir().unwrap();
        let held = directory(root.path());
        let store = root.path().join(STORE);
        fs::write(&store, b"before").unwrap();
        let initial = || fs::read(&store).unwrap() == b"before";
        let mut checks = 0;
        let result = publish(&held, b"winner", b"owner\n", Destination::Replace, || {
            checks += 1;
            if checks == 2 {
                assert_eq!(
                    publish(&held, b"rival", b"rival\n", Destination::Replace, initial),
                    Err(Failure::Locked)
                );
            }
            initial()
        });
        assert_eq!(checks, 2);
        assert_eq!(result, Ok(Published::Clean));
        assert_eq!(
            publish(&held, b"rival", b"rival\n", Destination::Replace, initial),
            Err(Failure::Conflict)
        );
        assert_eq!(fs::read(store).unwrap(), b"winner");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn replacement_refuses_late_store_drift_without_publishing() {
        let root = tempfile::tempdir().unwrap();
        let held = directory(root.path());
        let store = root.path().join(STORE);
        fs::write(&store, b"before").unwrap();
        let mut checks = 0;
        let result = publish(&held, b"append", b"owner\n", Destination::Replace, || {
            checks += 1;
            if checks == 2 {
                fs::write(&store, b"external drift").unwrap();
            }
            fs::read(&store).unwrap() == b"before"
        });
        assert_eq!(checks, 2);
        assert_eq!(result, Err(Failure::Conflict));
        assert_eq!(fs::read(store).unwrap(), b"external drift");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_late_incumbent_cannot_be_replaced_after_revalidation() {
        let root = tempfile::tempdir().unwrap();
        let held = directory(root.path());
        let published = publish(&held, b"record", b"owner\n", Destination::Absent, || {
            fs::write(root.path().join(STORE), b"incumbent").unwrap();
            true
        });
        assert_eq!(published, Err(Failure::Conflict));
        assert_eq!(fs::read(root.path().join(STORE)).unwrap(), b"incumbent");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
