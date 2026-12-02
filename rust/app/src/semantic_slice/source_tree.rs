use std::io::{self, Read};
use std::path::Path;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix::Directory;
#[cfg(windows)]
use windows::Directory;

const MAX_SOURCE_BYTES: u64 = 1024 * 1024;
const MAX_TREE_DEPTH: usize = 64;
const MAX_ENTRIES: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    File,
    Directory,
    Other,
}

pub(super) fn visit(root: &Path, document: impl FnMut(&str, &str) -> Option<()>) -> Option<()> {
    visit_with_limit(root, MAX_ENTRIES, document)
}

fn visit_with_limit(
    root: &Path,
    mut entries_remaining: usize,
    mut document: impl FnMut(&str, &str) -> Option<()>,
) -> Option<()> {
    let root = Directory::root(root).ok()?;
    let Some(workspace) = optional_directory(&root, ".semctx").ok()? else {
        return Some(());
    };
    debit(&mut entries_remaining).ok()?;
    if let Some(working) = optional_directory(&workspace, "working").ok()? {
        debit(&mut entries_remaining).ok()?;
        if entry(&working, "active-change.sem").ok()?.is_some() {
            return None;
        }
        for file in ["handoff.json", "handoff.md"] {
            if let Some(kind) = entry(&working, file).ok()? {
                debit(&mut entries_remaining).ok()?;
                if kind != Entry::File {
                    return None;
                }
            }
        }
    }
    let Some(semantic) = optional_directory(&workspace, "semantic").ok()? else {
        return Some(());
    };
    debit(&mut entries_remaining).ok()?;
    for name in ["changes", "targets"] {
        if entry(&semantic, name)
            .ok()?
            .is_some_and(|kind| kind != Entry::Directory)
        {
            return None;
        }
    }
    let mut bytes_remaining = MAX_SOURCE_BYTES;
    walk(
        &semantic,
        ".semctx/semantic",
        MAX_TREE_DEPTH,
        &mut bytes_remaining,
        &mut entries_remaining,
        &mut document,
    )
}

fn debit(remaining: &mut usize) -> io::Result<()> {
    *remaining = remaining
        .checked_sub(1)
        .ok_or_else(|| io::Error::other("semantic tree exceeds the entry limit"))?;
    Ok(())
}

fn entry(directory: &Directory, name: &str) -> io::Result<Option<Entry>> {
    match directory.entry(name) {
        Ok(kind) => Ok(Some(kind)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn optional_directory(directory: &Directory, name: &str) -> io::Result<Option<Directory>> {
    match directory.child(name) {
        Ok(child) => Ok(Some(child)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn walk(
    directory: &Directory,
    prefix: &str,
    depth_remaining: usize,
    bytes_remaining: &mut u64,
    entries_remaining: &mut usize,
    document: &mut impl FnMut(&str, &str) -> Option<()>,
) -> Option<()> {
    let mut names = directory.names(entries_remaining).ok()?;
    names.sort();
    for name in names {
        if !valid_entry_name(&name) {
            return None;
        }
        let relative = format!("{prefix}/{name}");
        match directory.entry(&name).ok()? {
            Entry::Directory => walk(
                &directory.child(&name).ok()?,
                &relative,
                depth_remaining.checked_sub(1)?,
                bytes_remaining,
                entries_remaining,
                document,
            )?,
            Entry::File if name.ends_with(".sem") => {
                let mut source = String::new();
                directory
                    .file(&name)
                    .ok()?
                    .take(*bytes_remaining + 1)
                    .read_to_string(&mut source)
                    .ok()?;
                *bytes_remaining = bytes_remaining.checked_sub(source.len() as u64)?;
                document(&relative, &source)?;
            }
            Entry::File => (),
            Entry::Other => return None,
        }
    }
    Some(())
}

fn valid_entry_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn entry_limit_includes_ancillary_files_and_all_authored_directories() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let semantic = root.join(".semctx/semantic");
        fs::create_dir_all(semantic.join("changes"))?;
        fs::create_dir_all(semantic.join("targets"))?;
        fs::write(semantic.join("changes/ignored.txt"), "")?;
        fs::write(semantic.join("targets/scoped.sem"), "goal goal:cap")?;
        let working = root.join(".semctx/working");
        fs::create_dir(&working)?;
        fs::write(working.join("handoff.md"), "")?;

        let mut documents = Vec::new();
        assert_eq!(visit_with_limit(&root, 7, |_, _| Some(())), None);
        assert_eq!(
            visit_with_limit(&root, 8, |name, _| {
                documents.push(name.to_owned());
                Some(())
            }),
            Some(())
        );
        assert_eq!(documents, [".semctx/semantic/targets/scoped.sem"]);
        Ok(())
    }
}
