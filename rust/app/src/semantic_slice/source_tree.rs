use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[cfg(feature = "native-only")]
pub(crate) mod changes;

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
    Linked,
    #[cfg(windows)]
    Reparse,
    Other,
}

enum ActiveInput {
    #[cfg(feature = "native-only")]
    ValidateOnly,
    Refuse,
    Capture,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CaptureError {
    Unsupported,
    InvalidActiveEntry,
}

#[derive(PartialEq, Eq)]
pub(crate) struct ModelInputs {
    pub(crate) versioned: Vec<(String, String)>,
    pub(crate) active: Option<String>,
}

pub(crate) enum HandoffReadError {
    InvalidEntry,
    Linked(PathBuf),
    WrongType(PathBuf, &'static str),
    Unsupported,
}

pub(crate) fn read_handoff(root_path: &Path) -> Result<Option<String>, HandoffReadError> {
    use HandoffReadError::Unsupported;
    let anchored_path = if root_path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root_path
    };
    let root = Directory::root(anchored_path).map_err(|_| Unsupported)?;
    let Some(workspace) = handoff_directory(&root, root_path, ".semctx")? else {
        return Ok(None);
    };
    let workspace_path = root_path.join(".semctx");
    if let Some(semantic) = handoff_directory(&workspace, &workspace_path, "semantic")? {
        let path = workspace_path.join("semantic");
        for name in ["changes", "targets"] {
            handoff_directory(&semantic, &path, name)?;
        }
    }
    let Some(working) = handoff_directory(&workspace, &workspace_path, "working")? else {
        return Ok(None);
    };
    let path = workspace_path.join("working");
    handoff_entry(&working, &path, "active-change.sem", Entry::File)?;
    let present = handoff_entry(&working, &path, "handoff.json", Entry::File)?;
    handoff_entry(&working, &path, "handoff.md", Entry::File)?;
    if !present {
        return Ok(None);
    }
    read_source(&working, "handoff.json", &mut { MAX_SOURCE_BYTES })
        .map(Some)
        .ok_or(Unsupported)
}

fn handoff_entry(
    directory: &Directory,
    path: &Path,
    name: &str,
    expected: Entry,
) -> Result<bool, HandoffReadError> {
    use HandoffReadError::{Linked, Unsupported, WrongType};
    let Some(actual) = entry(directory, name).map_err(|_| Unsupported)? else {
        return Ok(false);
    };
    if actual == expected {
        return Ok(true);
    }
    match actual {
        Entry::Linked => Err(Linked(path.join(name))),
        #[cfg(windows)]
        Entry::Reparse => Err(HandoffReadError::InvalidEntry),
        _ => Err(WrongType(
            path.join(name),
            if expected == Entry::File {
                "file"
            } else {
                "directory"
            },
        )),
    }
}

fn handoff_directory(
    directory: &Directory,
    path: &Path,
    name: &str,
) -> Result<Option<Directory>, HandoffReadError> {
    if !handoff_entry(directory, path, name, Entry::Directory)? {
        return Ok(None);
    }
    directory
        .child(name)
        .map(Some)
        .map_err(|_| HandoffReadError::Unsupported)
}

pub(crate) fn capture(root: &Path) -> Result<ModelInputs, CaptureError> {
    let mut versioned = Vec::new();
    let active = visit_with_limit(root, MAX_ENTRIES, ActiveInput::Capture, |name, source| {
        versioned.push((name.to_owned(), source.to_owned()));
        Some(())
    })?;
    Ok(ModelInputs { versioned, active })
}

#[cfg(feature = "native-only")]
pub(super) fn capture_versioned(root: &Path) -> Result<Vec<(String, String)>, CaptureError> {
    let mut versioned = Vec::new();
    visit_with_limit(
        root,
        MAX_ENTRIES,
        ActiveInput::ValidateOnly,
        |name, source| {
            versioned.push((name.to_owned(), source.to_owned()));
            Some(())
        },
    )?;
    Ok(versioned)
}

pub(super) fn visit(root: &Path, document: impl FnMut(&str, &str) -> Option<()>) -> Option<()> {
    visit_with_limit(root, MAX_ENTRIES, ActiveInput::Refuse, document)
        .ok()
        .map(drop)
}

fn visit_with_limit(
    root: &Path,
    mut entries_remaining: usize,
    active_input: ActiveInput,
    mut document: impl FnMut(&str, &str) -> Option<()>,
) -> Result<Option<String>, CaptureError> {
    use CaptureError::{InvalidActiveEntry, Unsupported};
    let root = Directory::root(root).map_err(|_| Unsupported)?;
    let Some(workspace) = optional_directory(&root, ".semctx").map_err(|_| Unsupported)? else {
        return Ok(None);
    };
    debit(&mut entries_remaining).map_err(|_| Unsupported)?;
    let mut bytes_remaining = MAX_SOURCE_BYTES;
    let mut active = None;
    if let Some(working) = optional_directory(&workspace, "working").map_err(|_| Unsupported)? {
        debit(&mut entries_remaining).map_err(|_| Unsupported)?;
        if let Some(kind) = entry(&working, "active-change.sem").map_err(|_| Unsupported)? {
            if matches!(active_input, ActiveInput::Refuse) {
                return Err(Unsupported);
            }
            if kind != Entry::File {
                return Err(InvalidActiveEntry);
            }
            debit(&mut entries_remaining).map_err(|_| Unsupported)?;
            if matches!(active_input, ActiveInput::Capture) {
                active = Some(
                    read_source(&working, "active-change.sem", &mut bytes_remaining)
                        .ok_or(Unsupported)?,
                );
            }
        }
        for file in ["handoff.json", "handoff.md"] {
            if let Some(kind) = entry(&working, file).map_err(|_| Unsupported)? {
                debit(&mut entries_remaining).map_err(|_| Unsupported)?;
                if kind != Entry::File {
                    return Err(Unsupported);
                }
            }
        }
    }
    let Some(semantic) = optional_directory(&workspace, "semantic").map_err(|_| Unsupported)?
    else {
        return Ok(active);
    };
    debit(&mut entries_remaining).map_err(|_| Unsupported)?;
    for name in ["changes", "targets"] {
        if entry(&semantic, name)
            .map_err(|_| Unsupported)?
            .is_some_and(|kind| kind != Entry::Directory)
        {
            return Err(Unsupported);
        }
    }
    walk(
        &semantic,
        ".semctx/semantic",
        MAX_TREE_DEPTH,
        &mut bytes_remaining,
        &mut entries_remaining,
        &mut document,
    )
    .ok_or(Unsupported)?;
    Ok(active)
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
    names.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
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
                document(&relative, &read_source(directory, &name, bytes_remaining)?)?;
            }
            Entry::File => (),
            #[cfg(windows)]
            Entry::Reparse => return None,
            Entry::Linked | Entry::Other => return None,
        }
    }
    Some(())
}

fn read_source(directory: &Directory, name: &str, bytes_remaining: &mut u64) -> Option<String> {
    let mut source = String::new();
    directory
        .file(name)
        .ok()?
        .take(*bytes_remaining + 1)
        .read_to_string(&mut source)
        .ok()?;
    *bytes_remaining = bytes_remaining.checked_sub(source.len() as u64)?;
    Some(source)
}

fn valid_entry_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', '\0'])
}

pub(crate) fn workspace_artifact(root: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    if !valid_entry_name(name) {
        return Err(io::Error::other("invalid workspace artifact name"));
    }
    let root = Directory::root(root)?;
    let Some(workspace) = optional_directory(&root, ".semctx")? else {
        return Ok(None);
    };
    let Some(kind) = entry(&workspace, name)? else {
        return Ok(None);
    };
    if kind != Entry::File {
        return Err(io::Error::other(
            "workspace artifact must be a regular file",
        ));
    }
    let mut bytes = Vec::new();
    workspace
        .file(name)?
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err(io::Error::other("workspace artifact exceeds capture limit"));
    }
    Ok(Some(bytes))
}

pub(super) fn read_root_artifact(root: &Path, name: &str) -> Option<String> {
    if !valid_entry_name(name) {
        return None;
    }
    let directory = Directory::root(root).ok()?;
    read_source(&directory, name, &mut { MAX_SOURCE_BYTES })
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
        assert_eq!(
            visit_with_limit(&root, 7, ActiveInput::Refuse, |_, _| Some(())),
            Err(CaptureError::Unsupported)
        );
        assert_eq!(
            visit_with_limit(&root, 8, ActiveInput::Refuse, |name, _| {
                documents.push(name.to_owned());
                Some(())
            }),
            Ok(None)
        );
        assert_eq!(documents, [".semctx/semantic/targets/scoped.sem"]);
        Ok(())
    }
}
