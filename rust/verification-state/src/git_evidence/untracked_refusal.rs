use super::{
    ExpectedWorktree, UNTRACKED, UntrackedNotRecordable, capture_tracked_state,
    exact_worktree_root, file_mode, git, records, refuse,
};
use rustix::fs::{Mode, OFlags, open, openat};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const TRACKED_LIMIT: u64 = 8 * 1024 * 1024;
const UNTRACKED_LIMIT: u64 = 1024 * 1024;

pub fn observe_untracked_record_refusal(
    caller_root: &Path,
    previous_error: &io::Error,
) -> io::Result<Option<Vec<String>>> {
    if !previous_error
        .get_ref()
        .is_some_and(|error| error.is::<UntrackedNotRecordable>())
    {
        return Ok(None);
    }
    let directory = directory(caller_root)?;
    let root = exact_worktree_root(caller_root)?;
    if !same_directory(&directory, &root)? {
        return Err(refuse("repository moved during untracked refusal capture"));
    }
    let git_directory = directory_at(&directory, ".git")?;
    let inventory = git(&root, &UNTRACKED)?;
    let mut paths = records(&inventory)?.collect::<Vec<_>>();
    paths.sort_unstable();
    if paths.is_empty()
        || paths.len() > 16
        || paths.windows(2).any(|pair| pair[0] == pair[1])
        || paths.iter().any(|path| !ordinary_untracked_path(path))
    {
        return Err(refuse("untracked paths outside refusal observation scope"));
    }

    let tracked = || {
        capture_tracked_state(
            &root,
            ExpectedWorktree::Clean,
            &inventory,
            TRACKED_LIMIT,
            None,
            |_, entry, remaining| {
                let file = ordinary_file(&directory, entry.path)?;
                if !file_mode(&file.metadata()?, entry.mode) {
                    return Err(refuse("tracked mode differs from the index"));
                }
                read_file(file, remaining)
            },
        )
    };
    let before = untracked_snapshot(&directory, &paths)?;
    let first = tracked()?;
    let second = tracked()?;
    let after = untracked_snapshot(&directory, &paths)?;
    if first != second
        || before != after
        || git(&root, &UNTRACKED)? != inventory
        || !same_directory(&directory, &root)?
        || !same_directory(&git_directory, &root.join(".git"))?
    {
        return Err(refuse(
            "repository changed during untracked refusal capture",
        ));
    }
    Ok(Some(paths.into_iter().map(str::to_owned).collect()))
}

fn ordinary_untracked_path(path: &str) -> bool {
    path.len() <= 255
        && path.split('/').count() <= 8
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | ".." | ".git")
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
}

fn directory(path: &Path) -> io::Result<File> {
    Ok(open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

fn directory_at(parent: &File, name: &str) -> io::Result<File> {
    Ok(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

fn same_directory(original: &File, path: &Path) -> io::Result<bool> {
    let old = original.metadata()?;
    let current = directory(path)?.metadata()?;
    Ok((old.dev(), old.ino()) == (current.dev(), current.ino()))
}

fn ordinary_file(root: &File, path: &str) -> io::Result<File> {
    let mut current = root.try_clone()?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_some() {
            current = directory_at(&current, part)?;
        } else {
            let file: File = openat(
                &current,
                part,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?
            .into();
            if !file.metadata()?.is_file() {
                return Err(refuse("expected an ordinary verification input"));
            }
            return Ok(file);
        }
    }
    Err(refuse("empty verification input path"))
}

fn read_file(file: File, remaining: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(remaining + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > remaining {
        return Err(refuse("file bytes exceed refusal observation limit"));
    }
    Ok(bytes)
}

#[derive(PartialEq, Eq)]
struct ObservedFile {
    identity: (u64, u64),
    mode: u32,
    content: [u8; 32],
}

fn untracked_snapshot(root: &File, paths: &[&str]) -> io::Result<Vec<ObservedFile>> {
    let mut remaining = UNTRACKED_LIMIT;
    paths
        .iter()
        .map(|path| {
            let file = ordinary_file(root, path)?;
            let metadata = file.metadata()?;
            let bytes = read_file(file, remaining)?;
            remaining -= bytes.len() as u64;
            Ok(ObservedFile {
                identity: (metadata.dev(), metadata.ino()),
                mode: metadata.mode(),
                content: Sha256::digest(bytes).into(),
            })
        })
        .collect()
}
