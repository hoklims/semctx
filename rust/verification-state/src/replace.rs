use crate::{validate_baseline, validate_replaceable_baseline, verification_state_bytes};
use rustix::fs::{
    AtFlags, FlockOperation, Mode, OFlags, flock, fstat, open, openat, renameat, statat, unlinkat,
};
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const BASELINE: &str = "verification-state.json";
const BASELINE_LIMIT: u64 = 64 * 1024;

pub struct PriorBaseline {
    workspace: File,
    file: File,
    bytes: Vec<u8>,
}

impl PriorBaseline {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn revalidate(&self, root: &Path) -> io::Result<()> {
        check_unchanged(root, &self.workspace, self)
    }
}

pub fn capture_baseline(root: &Path) -> io::Result<PriorBaseline> {
    capture_with(root, validate_baseline)
}

pub fn capture_replaceable_baseline(root: &Path) -> io::Result<PriorBaseline> {
    capture_with(root, validate_replaceable_baseline)
}

fn capture_with(
    root: &Path,
    validate: impl FnOnce(&[u8]) -> io::Result<()>,
) -> io::Result<PriorBaseline> {
    let workspace = open_workspace(root)?;
    let mut file = open_baseline(&workspace)?;
    let bytes = read_baseline(&mut file)?;
    validate(&bytes)?;
    Ok(PriorBaseline {
        workspace,
        file,
        bytes,
    })
}

pub fn replace_baseline(root: &Path, prior: &PriorBaseline, input: &str) -> io::Result<()> {
    replace_baseline_if(root, prior, input, || Ok(()))
}

pub fn replace_baseline_if(
    root: &Path,
    prior: &PriorBaseline,
    input: &str,
    validate: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let bytes = verification_state_bytes(input)?;
    validate_baseline(&bytes)?;
    let workspace = open_workspace(root)?;
    if !same_identity(&workspace.metadata()?, &prior.workspace.metadata()?) {
        return Err(changed());
    }
    let current = open_baseline(&workspace)?;
    flock(&current, FlockOperation::NonBlockingLockExclusive)?;
    check_unchanged(root, &workspace, prior)?;
    let suffix = getrandom::u64().map_err(io::Error::other)?;
    let temporary = format!(".verification-state-{suffix:016x}");
    let file = openat(
        &workspace,
        temporary.as_str(),
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH,
    )?;
    let mut staged = File::from(file);
    let result = (|| {
        staged.write_all(&bytes)?;
        validate()?;
        check_unchanged(root, &workspace, prior)?;
        let staged_metadata = staged.metadata()?;
        staged.rewind()?;
        if read_baseline(&mut staged)? != bytes
            || !same_snapshot(&staged_metadata, &staged.metadata()?)
            || !owns_staging(&workspace, &temporary, &staged)?
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "staged verification baseline changed",
            ));
        }
        renameat(&workspace, temporary.as_str(), &workspace, BASELINE)?;
        Ok(())
    })();
    if result.is_err() && owns_staging(&workspace, &temporary, &staged).unwrap_or(false) {
        let _ = unlinkat(&workspace, temporary.as_str(), AtFlags::empty());
    }
    result
}

fn owns_staging(workspace: &File, name: &str, staged: &File) -> io::Result<bool> {
    let candidate = fstat(staged)?;
    let named = statat(workspace, name, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(candidate.st_dev == named.st_dev && candidate.st_ino == named.st_ino)
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "prior verification baseline changed",
    )
}

fn open_workspace(root: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let root = open(root, flags, Mode::empty())?;
    Ok(openat(&root, ".semctx", flags, Mode::empty())?.into())
}

fn open_baseline(workspace: &File) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = File::from(openat(workspace, BASELINE, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected regular verification baseline",
        ));
    }
    Ok(file)
}

fn read_baseline(file: &mut File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(BASELINE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > BASELINE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "verification baseline exceeds capture limit",
        ));
    }
    Ok(bytes)
}

fn same_identity(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
}

fn same_snapshot(left: &Metadata, right: &Metadata) -> bool {
    same_identity(left, right)
        && left.len() == right.len()
        && left.mtime() == right.mtime()
        && left.mtime_nsec() == right.mtime_nsec()
        && left.ctime() == right.ctime()
        && left.ctime_nsec() == right.ctime_nsec()
}

fn check_unchanged(root: &Path, workspace: &File, prior: &PriorBaseline) -> io::Result<()> {
    if !same_identity(&open_workspace(root)?.metadata()?, &workspace.metadata()?) {
        return Err(changed());
    }
    let mut observed = open_baseline(workspace)?;
    if !same_identity(&observed.metadata()?, &prior.file.metadata()?)
        || read_baseline(&mut observed)? != prior.bytes
    {
        return Err(changed());
    }
    Ok(())
}
