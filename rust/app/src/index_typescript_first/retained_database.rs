use rustix::fs::{FileType, Mode, OFlags, fstat, openat};
use std::fs::File;
use std::os::fd::BorrowedFd;

#[derive(Clone, Copy)]
pub(super) struct DatabaseDiagnostics {
    pub(super) not_ordinary: &'static str,
    pub(super) replaced: &'static str,
}

pub(super) struct Database {
    pub(super) file: File,
    diagnostics: DatabaseDiagnostics,
    pub(super) initial: rustix::fs::Stat,
    published: bool,
}

impl Database {
    pub(super) fn open(
        parent: BorrowedFd<'_>,
        diagnostics: DatabaseDiagnostics,
    ) -> std::io::Result<Self> {
        let file = File::from(openat(
            parent,
            "semctx.db",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let initial = fstat(&file)?;
        if FileType::from_raw_mode(initial.st_mode) != FileType::RegularFile
            || initial.st_nlink != 1
        {
            return Err(std::io::Error::other(diagnostics.not_ordinary));
        }
        Ok(Self {
            file,
            initial,
            diagnostics,
            published: false,
        })
    }

    pub(super) fn matches_named(&self, parent: BorrowedFd<'_>) -> std::io::Result<bool> {
        self.matches_generation(parent, self.published)
    }

    pub(super) fn matches_staged(&self, parent: BorrowedFd<'_>) -> std::io::Result<bool> {
        self.matches_generation(parent, true)
    }

    fn matches_generation(
        &self,
        parent: BorrowedFd<'_>,
        compare_ctime: bool,
    ) -> std::io::Result<bool> {
        let named = Self::open(parent, self.diagnostics)?;
        let held = fstat(&self.file)?;
        Ok([&named.initial, &held].into_iter().all(|current| {
            let initial = &self.initial;
            current.st_dev == initial.st_dev
                && current.st_ino == initial.st_ino
                && current.st_nlink == 1
                && current.st_size == initial.st_size
                && (current.st_mtime, current.st_mtime_nsec)
                    == (initial.st_mtime, initial.st_mtime_nsec)
                && (!compare_ctime
                    || (current.st_ctime, current.st_ctime_nsec)
                        == (initial.st_ctime, initial.st_ctime_nsec))
        }))
    }

    pub(super) fn keep_published(&mut self, parent: BorrowedFd<'_>) -> std::io::Result<()> {
        if !self.matches_named(parent)? {
            return Err(std::io::Error::other(self.diagnostics.replaced));
        }
        self.initial = fstat(&self.file)?;
        self.published = true;
        Ok(())
    }
}
