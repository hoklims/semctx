use super::{
    ExpectedWorktree, UNTRACKED, UntrackedNotRecordable, capture_tracked_state,
    exact_worktree_root, git, read_tracked_file, records, refuse,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

const TRACKED_LIMIT: u64 = 8 * 1024 * 1024;
const UNTRACKED_LIMIT: u64 = 1024 * 1024;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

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
    let root = exact_worktree_root(caller_root)?;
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
    let before = untracked_snapshot(&root, &paths)?;
    let first = capture_tracked_state(
        &root,
        ExpectedWorktree::Clean,
        &inventory,
        TRACKED_LIMIT,
        None,
        read_tracked_file,
    )?;
    let second = capture_tracked_state(
        &root,
        ExpectedWorktree::Clean,
        &inventory,
        TRACKED_LIMIT,
        None,
        read_tracked_file,
    )?;
    let after = untracked_snapshot(&root, &paths)?;
    if first != second
        || before != after
        || git(&root, &UNTRACKED)? != inventory
        || exact_worktree_root(caller_root)? != root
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

fn untracked_snapshot(root: &Path, paths: &[&str]) -> io::Result<Vec<[u8; 32]>> {
    let mut remaining = UNTRACKED_LIMIT;
    paths
        .iter()
        .map(|path| read_untracked(root, path, &mut remaining))
        .collect()
}

fn read_untracked(root: &Path, relative: &str, remaining: &mut u64) -> io::Result<[u8; 32]> {
    let mut path = root.to_path_buf();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(refuse("unsupported untracked verification input"));
        }
        if parts.peek().is_some() {
            if !metadata.is_dir() {
                return Err(refuse("unsupported untracked verification input"));
            }
        } else if !metadata.is_file() {
            return Err(refuse("unsupported untracked verification input"));
        }
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !metadata.is_file() {
        return Err(refuse("unsupported untracked verification input"));
    }
    if metadata.len() > *remaining {
        return Err(refuse("untracked paths outside refusal observation scope"));
    }
    let mut bytes = Vec::new();
    file.take(*remaining + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > *remaining {
        return Err(refuse("untracked paths outside refusal observation scope"));
    }
    *remaining -= bytes.len() as u64;
    Ok(Sha256::digest(bytes).into())
}
