use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, linkat, openat, statat, unlinkat};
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

pub fn publish_first(
    directory: &OwnedFd,
    record: &[u8],
    lock_record: &[u8],
    still_absent: impl FnOnce() -> bool,
) -> Result<Published, Failure> {
    let mut lock = OwnedEntry::create(directory, LOCK.to_owned(), Failure::Locked)?;
    let staged = (|| {
        lock.file.write_all(lock_record).map_err(|_| Failure::Io)?;
        require_store_absent(directory)?;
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
                let current = still_absent();
                require_store_absent(directory)?;
                if !current
                    || !lock.still_matches(&lock_before)?
                    || !stage.still_matches(&stage_before)?
                {
                    return Err(Failure::Conflict);
                }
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
                )?;
                Ok(Published::Clean)
            })();
            let cleanup = stage.remove();
            if cleanup.is_err() {
                return finish(publication, cleanup);
            }
            publication
        }
        Err(error) => Err(error),
    };
    finish(result, lock.remove())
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
        let published = publish_first(&held, b"record", b"owner\n", || {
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
            let published = publish_first(&held, b"record", b"owner\n", || {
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
        let published = publish_first(&held, b"record", b"owner\n", || {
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
        let published = publish_first(&held, b"record", b"owner\n", || {
            assert_eq!(
                publish_first(&held, b"rival", b"owner\n", || true),
                Err(Failure::Locked)
            );
            true
        });
        assert_eq!(published, Ok(Published::Clean));
        assert_eq!(fs::read(root.path().join(STORE)).unwrap(), b"record");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_late_incumbent_cannot_be_replaced_after_revalidation() {
        let root = tempfile::tempdir().unwrap();
        let held = directory(root.path());
        let published = publish_first(&held, b"record", b"owner\n", || {
            fs::write(root.path().join(STORE), b"incumbent").unwrap();
            true
        });
        assert_eq!(published, Err(Failure::Conflict));
        assert_eq!(fs::read(root.path().join(STORE)).unwrap(), b"incumbent");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
