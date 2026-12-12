use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, openat, statat};
use rustix::io::Errno;

use super::{EmptySemanticInputs, MAX_FILE_BYTES, SCAFFOLD_FILES, SealError, comments_only};

pub struct EmptySemanticRead(EmptySemanticInputs);

impl EmptySemanticRead {
    pub fn observe_at(workspace: BorrowedFd<'_>) -> Result<Self, SealError> {
        capture(workspace)
            .map(Self)
            .ok_or(SealError::UnsupportedEvidence)
    }

    pub fn still_matches_at(&self, workspace: BorrowedFd<'_>) -> bool {
        capture(workspace).is_some_and(|current| self.0 == current)
    }
}

fn capture(workspace: BorrowedFd<'_>) -> Option<EmptySemanticInputs> {
    let semantic = directory(workspace, "semantic")?;
    let working = directory(workspace, "working")?;
    let (semantic, working) = match (semantic, working) {
        (None, None) => return Some(EmptySemanticInputs::Absent),
        (Some(semantic), Some(working)) => (semantic, working),
        _ => return None,
    };
    let changes = directory(semantic.as_fd(), "changes")??;
    let semantic_stamp = fstat(&semantic).ok()?;
    let working_stamp = fstat(&working).ok()?;
    let changes_stamp = fstat(&changes).ok()?;
    names(&working, 0)?;
    names(&changes, 0)?;
    if !names(&semantic, SCAFFOLD_FILES.len())?
        .iter()
        .eq(SCAFFOLD_FILES)
    {
        return None;
    }
    let bytes = SCAFFOLD_FILES
        .iter()
        .filter(|name| **name != "changes")
        .map(|name| read_comments(&semantic, name))
        .collect::<Option<Vec<_>>>()?;
    let current = |parent, name, file: &OwnedFd, stamp: &Stat| {
        let named = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        let held = fstat(file).ok()?;
        (same_entry(stamp, &named) && same_entry(stamp, &held)).then_some(())
    };
    current(workspace, "working", &working, &working_stamp)?;
    current(workspace, "semantic", &semantic, &semantic_stamp)?;
    current(semantic.as_fd(), "changes", &changes, &changes_stamp)?;
    Some(EmptySemanticInputs::Scaffold(bytes))
}

fn directory(parent: BorrowedFd<'_>, name: &str) -> Option<Option<OwnedFd>> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    match openat(parent, name, flags, Mode::empty()) {
        Ok(directory) => Some(Some(directory)),
        Err(Errno::NOENT) => Some(None),
        Err(_) => None,
    }
}

fn names(directory: &OwnedFd, limit: usize) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(directory).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().to_str().ok()?;
        if matches!(name, "." | "..") {
            continue;
        }
        if names.len() == limit {
            return None;
        }
        names.push(name.to_owned());
    }
    names.sort_unstable();
    Some(names)
}

fn read_comments(directory: &OwnedFd, name: &str) -> Option<Vec<u8>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(openat(directory, name, flags, Mode::empty()).ok()?);
    let before = fstat(&file).ok()?;
    if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile {
        return None;
    }
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let held = fstat(&file).ok()?;
    let named = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    (bytes.len() as u64 <= MAX_FILE_BYTES
        && bytes.len() as i64 == before.st_size
        && same_entry(&before, &held)
        && same_entry(&before, &named)
        && comments_only(&bytes))
    .then_some(bytes)
}

fn same_entry(left: &Stat, right: &Stat) -> bool {
    left.st_dev == right.st_dev
        && left.st_ino == right.st_ino
        && left.st_mode == right.st_mode
        && left.st_size == right.st_size
        && left.st_mtime == right.st_mtime
        && left.st_mtime_nsec == right.st_mtime_nsec
        && left.st_ctime == right.st_ctime
        && left.st_ctime_nsec == right.st_ctime_nsec
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn retained_empty_model_checks_the_anchored_scaffold() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = File::open(temp.path()).unwrap();
        let absent = EmptySemanticRead::observe_at(workspace.as_fd()).unwrap();
        assert!(absent.still_matches_at(workspace.as_fd()));

        let semantic = temp.path().join("semantic");
        fs::create_dir_all(semantic.join("changes")).unwrap();
        fs::create_dir(temp.path().join("working")).unwrap();
        for name in SCAFFOLD_FILES.iter().filter(|name| **name != "changes") {
            fs::write(semantic.join(name), "# placeholder\n").unwrap();
        }
        let scaffold = EmptySemanticRead::observe_at(workspace.as_fd()).unwrap();
        assert!(scaffold.still_matches_at(workspace.as_fd()));
        assert!(!absent.still_matches_at(workspace.as_fd()));
        let goals = semantic.join("goals.sem");
        fs::write(&goals, "# changed placeholder\n").unwrap();
        assert!(!scaffold.still_matches_at(workspace.as_fd()));
        fs::write(&goals, "goal ordinary-input\n").unwrap();
        assert!(EmptySemanticRead::observe_at(workspace.as_fd()).is_err());
        fs::remove_file(&goals).unwrap();
        symlink("unknowns.sem", &goals).unwrap();
        assert!(EmptySemanticRead::observe_at(workspace.as_fd()).is_err());
    }
}
