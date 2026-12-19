use std::ffi::OsString;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::fstat;

use super::bind_scope_shared::{ParsedInvocation, execute_invocation, parse_invocation};
use crate::anchored_local_read::{
    RetainedInput, locate_current_dir, open_nofollow_directory_chain, same_node,
};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let invocation = match parse_invocation(&utf8)? {
        ParsedInvocation::Immediate(code) => return Some(code),
        ParsedInvocation::Ready(invocation) => invocation,
    };
    let (root, root_chain) = if invocation.raw_root.is_absolute() {
        (
            invocation.raw_root.to_owned(),
            open_nofollow_directory_chain(invocation.raw_root).ok()?,
        )
    } else {
        let (cwd, held) = locate_current_dir(Path::new("."), std::env::current_dir).ok()?;
        root_from_cwd(&cwd, &held, invocation.raw_root)?
    };
    let path = root.join(invocation.raw_input);
    let parent = path.parent()?;
    let filename = path.file_name()?;
    let chain = input_chain(&root, &root_chain, parent)?;
    let input = RetainedInput::open(chain.last()?.as_fd(), filename).ok()?;
    execute_invocation(&invocation, &root, &input.bytes, || {
        revalidate_inputs(&root, &root_chain, &path, &chain, &input)
    })
}

fn same_directory(left: &OwnedFd, right: &OwnedFd) -> bool {
    fstat(left)
        .ok()
        .zip(fstat(right).ok())
        .is_some_and(|(left, right)| same_node(&left, &right))
}

fn same_chain(held: &[OwnedFd], current: &[OwnedFd]) -> bool {
    held.len() == current.len()
        && held
            .iter()
            .zip(current)
            .all(|(left, right)| same_directory(left, right))
}

fn root_from_cwd(cwd: &Path, held: &OwnedFd, relative: &Path) -> Option<(PathBuf, Vec<OwnedFd>)> {
    let root = cwd.join(relative).components().collect::<PathBuf>();
    let chain = open_nofollow_directory_chain(&root).ok()?;
    same_directory(held, chain.get(cwd.components().count().checked_sub(1)?)?)
        .then_some((root, chain))
}

fn input_chain(root: &Path, held_root: &[OwnedFd], parent: &Path) -> Option<Vec<OwnedFd>> {
    let chain = open_nofollow_directory_chain(parent).ok()?;
    if parent.starts_with(root) && !same_chain(held_root, chain.get(..held_root.len())?) {
        return None;
    }
    Some(chain)
}

fn revalidate_inputs(
    root: &Path,
    held_root: &[OwnedFd],
    path: &Path,
    held_input: &[OwnedFd],
    input: &RetainedInput,
) -> Option<()> {
    let current_root = open_nofollow_directory_chain(root).ok()?;
    if !same_chain(held_root, &current_root) {
        return None;
    }
    let current_input = input_chain(root, held_root, path.parent()?)?;
    if !same_chain(held_input, &current_input) {
        return None;
    }
    input
        .matches(RetainedInput::open(current_input.last()?.as_fd(), path.file_name()?).ok()?)
        .ok()?
        .then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn held_cwd_is_checked_before_observing_the_named_root() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?.join("root");
        fs::create_dir(&root)?;
        let (named, held) = locate_current_dir(&root, || {
            fs::rename(&root, root.with_extension("retired"))?;
            fs::create_dir(&root)?;
            Ok(root.clone())
        })?;
        assert!(root_from_cwd(&named, &held, Path::new(".")).is_none());
        Ok(())
    }

    #[test]
    fn input_must_still_belong_to_the_held_root_and_generation() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?.join("root");
        let parent = root.join("inputs");
        let path = parent.join("bindings.json");
        fs::create_dir_all(&parent)?;
        fs::write(&path, b"{}")?;
        let held_root = open_nofollow_directory_chain(&root)?;
        let held_input = input_chain(&root, &held_root, &parent).unwrap();
        let input = RetainedInput::open(
            held_input.last().unwrap().as_fd(),
            path.file_name().unwrap(),
        )?;
        assert!(revalidate_inputs(&root, &held_root, &path, &held_input, &input).is_some());
        let replacement = parent.join("same-bytes");
        fs::write(&replacement, b"{}")?;
        fs::rename(replacement, &path)?;
        assert!(revalidate_inputs(&root, &held_root, &path, &held_input, &input).is_none());
        fs::rename(&root, root.with_extension("retired"))?;
        fs::create_dir_all(&parent)?;
        fs::write(&path, b"{}")?;
        assert!(input_chain(&root, &held_root, &parent).is_none());
        Ok(())
    }
}
