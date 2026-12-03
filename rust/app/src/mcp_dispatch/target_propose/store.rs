use std::fs::File;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, RenameFlags, Stat, fstat, linkat, mkdirat, openat,
    renameat_with, statat, unlinkat,
};
use rustix::io::Errno;
use semctx_mcp_stdio::Cancellation;

use crate::anchored_local_read::{open_nofollow_directory_chain, same_node, same_snapshot};

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Cancelled,
    OutsideProfile,
    RevisionExists,
    Unavailable,
    CleanupIncomplete,
}

pub fn publish(
    root: &Path,
    target: &str,
    leaf: &str,
    bytes: &[u8],
    cancellation: &Cancellation,
    revalidate_inputs: impl FnOnce() -> io::Result<()>,
) -> Result<(), Refusal> {
    if bytes.len() > 1024 * 1024
        || !target
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        || !target
            .bytes()
            .last()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        || !target.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
        || !leaf
            .strip_prefix('r')
            .and_then(|value| value.strip_suffix(".target.json"))
            .is_some_and(|revision| {
                revision
                    .parse::<u64>()
                    .is_ok_and(|number| number > 0 && revision == number.to_string())
            })
    {
        return Err(Refusal::OutsideProfile);
    }
    if cancellation.is_cancelled() {
        return Err(Refusal::Cancelled);
    }
    let mut path = root.join(".semctx");
    let mut anchor = open_nofollow_directory_chain(&path).map_err(|_| Refusal::OutsideProfile)?;
    let workspace_position = anchor.len().checked_sub(1).ok_or(Refusal::OutsideProfile)?;
    let components = ["semantic", "targets", target];
    for (index, segment) in components.iter().enumerate() {
        let parent = anchor.last().ok_or(Refusal::OutsideProfile)?;
        let observed = match statat(parent, *segment, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => {
                let temporary = ignored_stage_name(root, true)?;
                return publish_missing_tree(
                    TreeDestination {
                        workspace: &anchor[workspace_position],
                        parent,
                        temporary: &temporary,
                        missing: &components[index..],
                    },
                    leaf,
                    bytes,
                    cancellation,
                    || {
                        revalidate_inputs()?;
                        require_current_chain(&path, &anchor)
                    },
                );
            }
            Err(_) => return Err(Refusal::Unavailable),
        };
        let child = open_directory(parent, segment, &observed)?;
        path.push(segment);
        anchor.push(child);
    }
    let parent = anchor.last().ok_or(Refusal::OutsideProfile)?;
    match statat(parent, leaf, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat)
            if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                && stat.st_nlink == 1 =>
        {
            return Err(Refusal::RevisionExists);
        }
        Ok(_) => return Err(Refusal::OutsideProfile),
        Err(Errno::NOENT) => (),
        Err(_) => return Err(Refusal::Unavailable),
    }
    let temporary = ignored_stage_name(root, false)?;
    publish_from_workspace(
        &temporary,
        &anchor[workspace_position],
        parent,
        leaf,
        bytes,
        cancellation,
        || {
            revalidate_inputs()?;
            require_current_chain(&path, &anchor)
        },
    )
}

fn publish_from_workspace(
    temporary: &str,
    workspace: &rustix::fd::OwnedFd,
    destination: &rustix::fd::OwnedFd,
    leaf: &str,
    bytes: &[u8],
    cancellation: &Cancellation,
    revalidate_inputs: impl FnOnce() -> io::Result<()>,
) -> Result<(), Refusal> {
    let workspace_stat = fstat(workspace).map_err(|_| Refusal::Unavailable)?;
    let parent_stat = fstat(destination).map_err(|_| Refusal::Unavailable)?;
    if workspace_stat.st_dev != parent_stat.st_dev {
        return Err(Refusal::OutsideProfile);
    }
    if cancellation.is_cancelled() {
        return Err(Refusal::Cancelled);
    }
    let descriptor = openat(
        workspace,
        temporary,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(0o644),
    )
    .map_err(|_| Refusal::Unavailable)?;
    let mut file = File::from(descriptor);
    let initial = fstat(&file).map_err(|_| Refusal::CleanupIncomplete)?;
    let result = (|| {
        file.write_all(bytes).map_err(|_| Refusal::Unavailable)?;
        let staged = fstat(&file).map_err(|_| Refusal::Unavailable)?;
        revalidate_inputs().map_err(|_| Refusal::Unavailable)?;
        let held = fstat(&file).map_err(|_| Refusal::Unavailable)?;
        let named = statat(workspace, temporary, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| Refusal::Unavailable)?;
        if staged.st_nlink != 1
            || held.st_nlink != 1
            || named.st_nlink != 1
            || !same_snapshot(&staged, &held)
            || !same_snapshot(&staged, &named)
        {
            return Err(Refusal::Unavailable);
        }
        let publication = cancellation
            .publish_if_active(|| linkat(workspace, temporary, destination, leaf, AtFlags::empty()))
            .ok_or(Refusal::Cancelled)?;
        match publication {
            Ok(()) => (),
            Err(Errno::EXIST) => return Err(Refusal::RevisionExists),
            Err(_) => return Err(Refusal::Unavailable),
        }
        let published = statat(destination, leaf, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| Refusal::Unavailable)?;
        if !same_node(&published, &staged) {
            return Err(Refusal::Unavailable);
        }
        Ok(())
    })();
    let current = statat(workspace, temporary, AtFlags::SYMLINK_NOFOLLOW);
    if !current.is_ok_and(|entry| same_node(&initial, &entry))
        || unlinkat(workspace, temporary, AtFlags::empty()).is_err()
    {
        return Err(Refusal::CleanupIncomplete);
    }
    result
}

fn ignored_stage_name(root: &Path, directory: bool) -> Result<String, Refusal> {
    let nonce = getrandom::u64().map_err(|_| Refusal::Unavailable)?;
    let temporary = format!(".semctx-target-{nonce:016x}.tmp");
    let relative = format!(".semctx/{temporary}{}", if directory { "/" } else { "" });
    let ignore = semctx_git_observation::git_object_output(
        root,
        &["check-ignore", "-q", "--", &relative],
        4096,
    )
    .map_err(|_| Refusal::Unavailable)?;
    if !ignore.status.success() || !ignore.stdout.is_empty() || !ignore.stderr.is_empty() {
        return Err(Refusal::OutsideProfile);
    }
    Ok(temporary)
}

fn open_directory(parent: &OwnedFd, name: &str, observed: &Stat) -> Result<OwnedFd, Refusal> {
    if FileType::from_raw_mode(observed.st_mode) != FileType::Directory {
        return Err(Refusal::OutsideProfile);
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let child = openat(parent, name, flags, Mode::empty()).map_err(|_| Refusal::Unavailable)?;
    if !same_node(observed, &fstat(&child).map_err(|_| Refusal::Unavailable)?) {
        return Err(Refusal::Unavailable);
    }
    Ok(child)
}

struct StagedDirectory<'a> {
    name: &'a str,
    descriptor: OwnedFd,
}

fn create_directory<'a>(parent: &OwnedFd, name: &'a str) -> Result<StagedDirectory<'a>, Refusal> {
    mkdirat(parent, name, Mode::from_bits_truncate(0o777)).map_err(|_| Refusal::Unavailable)?;
    let observed =
        statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| Refusal::CleanupIncomplete)?;
    let descriptor =
        open_directory(parent, name, &observed).map_err(|_| Refusal::CleanupIncomplete)?;
    Ok(StagedDirectory { name, descriptor })
}

struct TreeDestination<'a> {
    workspace: &'a OwnedFd,
    parent: &'a OwnedFd,
    temporary: &'a str,
    missing: &'a [&'a str],
}

fn publish_missing_tree(
    destination: TreeDestination<'_>,
    leaf: &str,
    bytes: &[u8],
    cancellation: &Cancellation,
    revalidate_inputs: impl FnOnce() -> io::Result<()>,
) -> Result<(), Refusal> {
    let TreeDestination {
        workspace,
        parent: destination,
        temporary,
        missing,
    } = destination;
    let (first, rest) = missing.split_first().ok_or(Refusal::OutsideProfile)?;
    let workspace_status = fstat(workspace).map_err(|_| Refusal::Unavailable)?;
    if workspace_status.st_dev != fstat(destination).map_err(|_| Refusal::Unavailable)?.st_dev {
        return Err(Refusal::OutsideProfile);
    }
    if cancellation.is_cancelled() {
        return Err(Refusal::Cancelled);
    }
    let mut staged = vec![create_directory(workspace, temporary)?];
    let mut staged_file = None;
    let mut published = false;
    let result = (|| {
        for name in rest {
            let parent = &staged.last().ok_or(Refusal::Unavailable)?.descriptor;
            staged.push(create_directory(parent, name)?);
        }
        let parent = &staged.last().ok_or(Refusal::Unavailable)?.descriptor;
        let descriptor = openat(
            parent,
            leaf,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o644),
        )
        .map_err(|_| Refusal::Unavailable)?;
        staged_file = Some(File::from(descriptor));
        let file = staged_file.as_mut().ok_or(Refusal::Unavailable)?;
        file.write_all(bytes).map_err(|_| Refusal::Unavailable)?;
        let expected_file = fstat(&*file).map_err(|_| Refusal::Unavailable)?;
        let expected_tree = staged
            .iter()
            .map(|directory| fstat(&directory.descriptor))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Refusal::Unavailable)?;

        revalidate_inputs().map_err(|_| Refusal::Unavailable)?;
        let mut parent = workspace;
        for (directory, before) in staged.iter().zip(&expected_tree) {
            require_staged_entry(parent, directory.name, &directory.descriptor, before)?;
            parent = &directory.descriptor;
        }
        require_staged_entry(parent, leaf, &*file, &expected_file)?;
        cancellation
            .publish_if_active(|| {
                renameat_with(
                    workspace,
                    temporary,
                    destination,
                    *first,
                    RenameFlags::NOREPLACE,
                )
            })
            .ok_or(Refusal::Cancelled)?
            .map_err(|_| Refusal::Unavailable)?;
        published = true;
        let actual = statat(destination, *first, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| Refusal::Unavailable)?;
        if !same_node(&actual, &expected_tree[0]) {
            return Err(Refusal::Unavailable);
        }
        Ok(())
    })();
    if published {
        return result;
    }
    if let Some(file) = staged_file {
        let parent = &staged.last().ok_or(Refusal::CleanupIncomplete)?.descriptor;
        remove_owned(parent, leaf, &file, AtFlags::empty())?;
    }
    while let Some(directory) = staged.pop() {
        let parent = staged.last().map_or(workspace, |parent| &parent.descriptor);
        remove_owned(
            parent,
            directory.name,
            &directory.descriptor,
            AtFlags::REMOVEDIR,
        )?;
    }
    result
}

fn require_staged_entry(
    parent: &OwnedFd,
    name: &str,
    descriptor: impl rustix::fd::AsFd,
    expected: &Stat,
) -> Result<(), Refusal> {
    let held = fstat(descriptor).map_err(|_| Refusal::Unavailable)?;
    let named =
        statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| Refusal::Unavailable)?;
    if !same_snapshot(expected, &held) || !same_snapshot(expected, &named) {
        return Err(Refusal::Unavailable);
    }
    Ok(())
}

fn remove_owned(
    parent: &OwnedFd,
    name: &str,
    descriptor: impl rustix::fd::AsFd,
    flags: AtFlags,
) -> Result<(), Refusal> {
    let held = fstat(descriptor).map_err(|_| Refusal::CleanupIncomplete)?;
    let named =
        statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| Refusal::CleanupIncomplete)?;
    if !same_node(&held, &named) {
        return Err(Refusal::CleanupIncomplete);
    }
    unlinkat(parent, name, flags).map_err(|_| Refusal::CleanupIncomplete)
}

pub(super) fn require_current_chain(path: &Path, anchor: &[rustix::fd::OwnedFd]) -> io::Result<()> {
    let current = open_nofollow_directory_chain(path)?;
    if anchor.len() == current.len()
        && anchor.iter().zip(&current).all(|(left, right)| {
            fstat(left)
                .and_then(|left| fstat(right).map(|right| same_node(&left, &right)))
                .unwrap_or(false)
        })
    {
        return Ok(());
    }
    Err(io::Error::other("target directory changed"))
}
