use std::error::Error;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, Stat, fstat, linkat, mkdirat, open, openat, statat, unlinkat,
};
use rustix::io::Errno;

use super::{IndexGeneration, IndexSnapshot, change_index_generation_if, checkpointed_first_index};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const NOFOLLOW: AtFlags = AtFlags::SYMLINK_NOFOLLOW;

pub struct FirstIndexWorkspace {
    root_path: PathBuf,
    workspace: OwnedFd,
    root: OwnedFd,
}

impl FirstIndexWorkspace {
    pub fn from_current_dir() -> io::Result<Self> {
        Self::open(Path::new("."), std::env::current_dir)
    }

    pub fn from_root(root: &Path) -> io::Result<Self> {
        Self::open(root, || std::fs::canonicalize(root))
    }

    fn open(root: &Path, path: impl FnOnce() -> io::Result<PathBuf>) -> io::Result<Self> {
        let root = open(root, DIRECTORY, Mode::empty())?;
        let workspace = openat(&root, ".semctx", DIRECTORY, Mode::empty())?;
        let anchor = Self {
            root_path: path()?,
            workspace,
            root,
        };
        anchor.require_current()?;
        Ok(anchor)
    }

    pub fn root_path(&self) -> &Path {
        &self.root_path
    }

    fn require_current(&self) -> io::Result<()> {
        let current_root = open(&self.root_path, DIRECTORY, Mode::empty())?;
        if !same_entry(&fstat(&self.root)?, &fstat(&current_root)?)
            || !same_entry(
                &fstat(&self.workspace)?,
                &statat(&current_root, ".semctx", NOFOLLOW)?,
            )
        {
            return Err(io::Error::other(
                "index workspace changed before publication",
            ));
        }
        Ok(())
    }

    pub fn current_workspace(&self) -> io::Result<BorrowedFd<'_>> {
        self.require_current()?;
        Ok(self.workspace.as_fd())
    }

    pub fn require_database_absent(&self) -> io::Result<()> {
        absent(self.current_workspace()?, "semctx.db".as_ref())
    }

    pub fn require_verification_state_absent(&self) -> io::Result<()> {
        absent(
            self.current_workspace()?,
            "verification-state.json".as_ref(),
        )
    }

    pub fn replace_existing_if(
        &self,
        expected: &IndexGeneration,
        snapshot: &IndexSnapshot,
        validate: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.change_existing_if(expected, Some(snapshot), validate)
    }

    pub fn mark_qualified_build_incomplete_if(
        &self,
        expected: &IndexGeneration,
        validate: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.change_existing_if(expected, None, validate)
    }

    fn change_existing_if(
        &self,
        expected: &IndexGeneration,
        snapshot: Option<&IndexSnapshot>,
        validate: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.require_current()?;
        let name = "semctx.db";
        let initial = statat(&self.workspace, name, NOFOLLOW)?;
        if FileType::from_raw_mode(initial.st_mode) != FileType::RegularFile {
            return Err("index must be an ordinary file".into());
        }
        let destination = self.root_path.join(".semctx").join(name);
        change_index_generation_if(&destination, expected, snapshot, || {
            validate()?;
            self.require_current()?;
            if !same_entry(&initial, &statat(&self.workspace, name, NOFOLLOW)?) {
                return Err("index changed before publication".into());
            }
            Ok(())
        })
    }

    pub fn publish_first_if(
        &self,
        snapshot: &IndexSnapshot,
        validate: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.publish_if(Some(snapshot), validate)
    }

    pub fn publish_pristine_if(
        &self,
        validate: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.publish_if(None, |_| validate())
    }

    fn publish_if(
        &self,
        snapshot: Option<&IndexSnapshot>,
        validate: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        self.require_current()?;
        let workspace = &self.workspace;
        let workspace_path = self.root_path.join(".semctx");
        let database_name = std::ffi::OsStr::new("semctx.db");
        require_absent(workspace, database_name)?;

        checkpointed_first_index(snapshot, |bytes| {
            let entropy = getrandom::u64().map_err(io::Error::other)?;
            let temporary = format!(".python-index-{entropy:016x}");
            mkdirat(workspace, temporary.as_str(), Mode::RWXU)?;
            let staging = openat(workspace, temporary.as_str(), DIRECTORY, Mode::empty())?;
            let staging_id = fstat(&staging)?;
            let file = openat(
                &staging,
                database_name,
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH,
            );
            let result = (|| {
                let file = file?;
                let file_id = fstat(&file)?;
                let result = (|| {
                    let mut file = File::from(file);
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    validate(&workspace_path.join(&temporary))?;
                    self.require_current()?;
                    (same_entry(
                        &staging_id,
                        &statat(workspace, temporary.as_str(), NOFOLLOW)?,
                    ) && same_entry(&file_id, &statat(&staging, database_name, NOFOLLOW)?))
                    .then_some(())
                    .ok_or("index staging entry changed before publication")?;
                    require_absent(workspace, database_name)?;
                    linkat(
                        &staging,
                        database_name,
                        workspace,
                        database_name,
                        AtFlags::empty(),
                    )?;
                    Ok(())
                })();
                discard_owned_entry(staging.as_fd(), database_name, &file_id, AtFlags::empty());
                result
            })();
            discard_owned_entry(
                workspace.as_fd(),
                std::ffi::OsStr::new(&temporary),
                &staging_id,
                AtFlags::REMOVEDIR,
            );
            result
        })
    }
}

fn discard_owned_entry(
    directory: BorrowedFd<'_>,
    name: &std::ffi::OsStr,
    observed: &Stat,
    flags: AtFlags,
) {
    if statat(directory, name, NOFOLLOW).is_ok_and(|entry| same_entry(observed, &entry))
        && let Err(error) = unlinkat(directory, name, flags)
    {
        eprintln!("semctx: owned Python index staging cleanup failed: {error}");
    }
}

fn same_entry(left: &Stat, right: &Stat) -> bool {
    left.st_dev == right.st_dev && left.st_ino == right.st_ino
}

fn require_absent(
    workspace: &impl std::os::fd::AsFd,
    database_name: &std::ffi::OsStr,
) -> io::Result<()> {
    absent(workspace.as_fd(), database_name)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = database_name.to_os_string();
        name.push(suffix);
        absent(workspace.as_fd(), &name)?;
    }
    Ok(())
}

fn absent(directory: BorrowedFd<'_>, name: &std::ffi::OsStr) -> io::Result<()> {
    match statat(directory, name, NOFOLLOW) {
        Err(Errno::NOENT) => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "first publication requires absent index and sidecars",
        )),
        Err(error) => Err(error.into()),
    }
}
