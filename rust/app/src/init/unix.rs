use super::{Outcome, completed, git_top_level, gitignore, init_report, workspace_refusal};
#[cfg(feature = "native-only")]
use super::{SetupScaffoldPhase, SetupSemanticConflict};
use rustix::fd::OwnedFd;
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, fstat, linkat, mkdirat, open, openat, renameat, statat,
    unlinkat,
};
use rustix::io::Errno;
use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const GITIGNORE_LIMIT: u64 = 1024 * 1024;

#[cfg(feature = "native-only")]
pub(crate) fn publish_setup_scaffold(
    root: &Path,
    scaffold: super::SetupScaffold<'_>,
    validate_publication: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    publish_setup_scaffold_inner(root, scaffold, validate_publication, None)
}

#[cfg(feature = "native-only")]
pub(crate) fn publish_setup_scaffold_with_progress(
    root: &Path,
    scaffold: super::SetupScaffold<'_>,
    validate_publication: impl FnOnce() -> io::Result<()>,
    mut progress: impl FnMut(SetupScaffoldPhase),
) -> io::Result<()> {
    publish_setup_scaffold_inner(root, scaffold, validate_publication, Some(&mut progress))
}

#[cfg(feature = "native-only")]
fn publish_setup_scaffold_inner(
    root: &Path,
    scaffold: super::SetupScaffold<'_>,
    validate_publication: impl FnOnce() -> io::Result<()>,
    progress: Option<&mut dyn FnMut(SetupScaffoldPhase)>,
) -> io::Result<()> {
    let directory = open(root, DIRECTORY, Mode::empty())?;
    let repository_root = root.canonicalize()?;
    if !ordinary_git_root(&repository_root, &directory)
        || entry_type(&directory, ".semctx")?.is_some()
        || !same_gitignore(&directory, scaffold.gitignore_before)?
    {
        return Err(io::Error::other(
            "setup inputs changed before scaffold publication",
        ));
    }
    validate_publication()?;
    let folder_mode = Mode::from_bits_truncate(0o777);
    let text_order = progress.is_some();
    let mut progress = progress;
    if let Some(notify) = progress.as_deref_mut() {
        notify(SetupScaffoldPhase::Started);
    }
    mkdirat(&directory, ".semctx", folder_mode)?;
    let workspace = openat(&directory, ".semctx", DIRECTORY, Mode::empty())?;
    mkdirat(&workspace, "context-packs", folder_mode)?;
    let write_config = || {
        write_file(&workspace, "config.json", false, |file| {
            file.write_all(scaffold.policy.as_bytes())
        })
    };
    if let Some(notify) = progress {
        write_config()?;
        notify(SetupScaffoldPhase::Configured);
        let occupied = match entry_type(&workspace, "semantic")? {
            Some(FileType::Symlink) => Some(SetupSemanticConflict::Linked),
            Some(kind) if kind != FileType::Directory => Some(SetupSemanticConflict::NotDirectory),
            _ => None,
        };
        if let Some(error) = occupied {
            return Err(io::Error::other(error));
        }
    }
    mkdirat(&workspace, "semantic", folder_mode)?;
    if text_order {
        let semantic = openat(&workspace, "semantic", DIRECTORY, Mode::empty())?;
        mkdirat(&semantic, "changes", folder_mode)?;
        mkdirat(&workspace, "working", folder_mode)?;
        write_semantic_templates(&semantic, scaffold.templates)?;
    } else {
        mkdirat(&workspace, "working", folder_mode)?;
        write_config()?;
        publish_semantic_templates(&workspace, scaffold.templates)?;
    }
    if !same_gitignore(&directory, scaffold.gitignore_before)? {
        return Err(io::Error::other(".gitignore changed during setup"));
    }
    if let Some(contents) = scaffold.gitignore_after {
        write_file(
            &directory,
            ".gitignore",
            scaffold.gitignore_before.is_some(),
            |file| file.write_all(contents.as_bytes()),
        )?;
    }
    Ok(())
}

#[cfg(feature = "native-only")]
fn publish_semantic_templates(
    workspace: &OwnedFd,
    templates: &[(String, String)],
) -> io::Result<()> {
    let semantic = open_or_create_dir(workspace, "semantic")?;
    open_or_create_dir(&semantic, "changes")?;
    open_or_create_dir(workspace, "working")?;
    write_semantic_templates(&semantic, templates)
}

#[cfg(feature = "native-only")]
fn open_or_create_dir(parent: &OwnedFd, name: &str) -> io::Result<OwnedFd> {
    let mode = Mode::from_bits_truncate(0o777);
    match entry_type(parent, name)? {
        None => mkdirat(parent, name, mode)?,
        Some(FileType::Directory) => {}
        Some(_) => return Err(io::Error::other(format!("{name} must be a directory"))),
    }
    openat(parent, name, DIRECTORY, Mode::empty()).map_err(Into::into)
}

#[cfg(feature = "native-only")]
fn write_semantic_templates(semantic: &OwnedFd, templates: &[(String, String)]) -> io::Result<()> {
    for (name, contents) in templates {
        if entry_type(semantic, name)?.is_none() {
            write_file(semantic, name, false, |file| {
                file.write_all(contents.as_bytes())
            })?;
        }
    }
    Ok(())
}

#[cfg(feature = "native-only")]
pub(crate) fn semantic_scaffold(
    root: &Path,
    templates: &[(String, String)],
    dry_run: bool,
) -> Option<super::SemanticScaffoldOutcome> {
    use super::SemanticScaffoldOutcome::{Completed, Failed, LinkedWorkspace};
    let directory = open(root, DIRECTORY, Mode::empty()).ok()?;
    let existing_workspace = match entry_type(&directory, ".semctx").ok()? {
        Some(FileType::Symlink) => return Some(LinkedWorkspace),
        Some(FileType::Directory) => {
            Some(openat(&directory, ".semctx", DIRECTORY, Mode::empty()).ok()?)
        }
        Some(_) => return None,
        None => None,
    };
    if let Some(workspace) = &existing_workspace {
        for name in ["semantic", "working"] {
            match entry_type(workspace, name).ok()? {
                Some(FileType::Symlink) => return Some(LinkedWorkspace),
                Some(FileType::Directory) | None => {}
                Some(_) => return None,
            }
        }
        if let Ok(semantic) = openat(workspace, "semantic", DIRECTORY, Mode::empty()) {
            match entry_type(&semantic, "changes").ok()? {
                Some(FileType::Symlink) => return Some(LinkedWorkspace),
                Some(FileType::Directory) | None => {}
                Some(_) => return None,
            }
            for (name, _) in templates {
                match entry_type(&semantic, name).ok()? {
                    Some(FileType::Symlink) => return Some(LinkedWorkspace),
                    Some(FileType::RegularFile) | None => {}
                    Some(_) => return None,
                }
            }
        }
    }
    let existing = match observe_gitignore(&directory).ok()? {
        Gitignore::Missing => None,
        Gitignore::Existing(contents) => Some(contents),
        Gitignore::Refused(_) => return None,
    };
    let (contents, changed) = gitignore::compute_gitignore(existing.as_deref().unwrap_or_default());
    let action = match (existing.is_some(), changed) {
        (false, _) => "create",
        (true, true) => "update",
        (true, false) => "present",
    };
    if dry_run {
        return Some(Completed(action));
    }
    if action == "update" {
        return None;
    }
    let result = (|| {
        let mode = Mode::from_bits_truncate(0o777);
        let workspace = match existing_workspace {
            Some(workspace) => workspace,
            None => {
                mkdirat(&directory, ".semctx", mode)?;
                openat(&directory, ".semctx", DIRECTORY, Mode::empty())?
            }
        };
        publish_semantic_templates(&workspace, templates)?;
        if !same_gitignore(&directory, existing.as_deref())? {
            return Err(io::Error::other(".gitignore changed during semantic init"));
        }
        if action == "create" {
            write_file(&directory, ".gitignore", false, |file| {
                file.write_all(contents.as_bytes())
            })?;
        }
        Ok(())
    })();
    Some(match result {
        Ok(()) => Completed(action),
        Err(error) => Failed(error),
    })
}

#[cfg(feature = "native-only")]
fn same_gitignore(directory: &OwnedFd, expected: Option<&str>) -> io::Result<bool> {
    Ok(match (observe_gitignore(directory)?, expected) {
        (Gitignore::Missing, None) => true,
        (Gitignore::Existing(current), Some(expected)) => current == expected,
        _ => false,
    })
}

pub(super) fn run(root: &Path, json: bool) -> Option<Outcome> {
    let directory = open(root, DIRECTORY, Mode::empty()).ok()?;
    let repository_root = root.canonicalize().ok()?;
    if !ordinary_git_root(&repository_root, &directory) {
        return None;
    }
    let already = match entry_type(&directory, ".semctx").ok()? {
        Some(FileType::Symlink) => return Some(workspace_refusal(root, true)),
        Some(FileType::Directory) => true,
        Some(_) => return Some(workspace_refusal(root, false)),
        None => false,
    };
    let _ = observe_gitignore(&directory).ok()?;
    let (disk_policy, payload) = init_report(root, &repository_root, already, |name| {
        statat(&directory, name, AtFlags::empty()).is_ok()
    })?;
    let result = initialize(&directory, &disk_policy, already);
    Some(completed(root, json, payload, result))
}

fn ordinary_git_root(root: &Path, directory: &OwnedFd) -> bool {
    matches!(entry_type(directory, ".git"), Ok(Some(FileType::Directory)))
        && git_top_level(root).as_deref() == Some(root)
        && open(root, DIRECTORY, Mode::empty())
            .ok()
            .and_then(|opened| fstat(&opened).ok())
            .zip(fstat(directory).ok())
            .is_some_and(|(current, original)| {
                (current.st_dev, current.st_ino) == (original.st_dev, original.st_ino)
            })
}

fn entry_type(directory: &OwnedFd, name: &str) -> io::Result<Option<FileType>> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) enum Gitignore {
    Missing,
    Existing(String),
    Refused(&'static str),
}

fn observe_gitignore(directory: &OwnedFd) -> io::Result<Gitignore> {
    read_gitignore(directory, |bytes| {
        String::from_utf8(bytes).map_err(io::Error::other)
    })
}

#[cfg(feature = "init-preset-dry-run-preview")]
pub(super) fn observe_preset_gitignore(directory: &OwnedFd) -> io::Result<Gitignore> {
    read_gitignore(directory, |bytes| {
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    })
}

fn read_gitignore(
    directory: &OwnedFd,
    decode: impl FnOnce(Vec<u8>) -> io::Result<String>,
) -> io::Result<Gitignore> {
    match entry_type(directory, ".gitignore")? {
        None => return Ok(Gitignore::Missing),
        Some(FileType::Symlink) => {
            return Ok(Gitignore::Refused("a linked .gitignore is unsupported"));
        }
        Some(FileType::RegularFile) => {}
        Some(_) => return Ok(Gitignore::Refused(".gitignore must be a regular file")),
    }
    let fd = openat(
        directory,
        ".gitignore",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    if FileType::from_raw_mode(fstat(&fd)?.st_mode) != FileType::RegularFile {
        return Ok(Gitignore::Refused(".gitignore must be a regular file"));
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(GITIGNORE_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > GITIGNORE_LIMIT {
        return Err(io::Error::other(".gitignore exceeds native init scope"));
    }
    decode(bytes).map(Gitignore::Existing)
}

fn initialize(
    directory: &OwnedFd,
    disk_policy: &str,
    already: bool,
) -> Result<Option<&'static str>, Box<dyn Error>> {
    let folder_mode = Mode::from_bits_truncate(0o777);
    if !already {
        mkdirat(directory, ".semctx", folder_mode)?;
    }
    let workspace = openat(directory, ".semctx", DIRECTORY, Mode::empty())?;
    match entry_type(&workspace, "context-packs")? {
        None => mkdirat(&workspace, "context-packs", folder_mode)?,
        Some(FileType::Directory) => {}
        Some(_) => {
            return Err(
                io::Error::other("workspace context-packs entry must be a directory").into(),
            );
        }
    }
    let config_exists = match entry_type(&workspace, "config.json")? {
        None => false,
        Some(FileType::RegularFile) => true,
        Some(_) => {
            return Err(io::Error::other("workspace config.json must be a regular file").into());
        }
    };
    write_file(&workspace, "config.json", config_exists, |file| {
        file.write_all(disk_policy.as_bytes())
    })?;
    match entry_type(&workspace, "semctx.db")? {
        None => {
            let scratch = tempfile::tempdir()?;
            let destination = scratch.path().join("semctx.db");
            semctx_index_write::initialize_pristine_index(&destination)?;
            let mut database = File::open(destination)?;
            write_file(&workspace, "semctx.db", false, |file| {
                io::copy(&mut database, file).map(|_| ())
            })?;
        }
        Some(FileType::RegularFile) => {}
        Some(_) => {
            return Err(io::Error::other("workspace database must be a regular file").into());
        }
    }

    let (existing, content) = match observe_gitignore(directory)? {
        Gitignore::Missing => (false, String::new()),
        Gitignore::Existing(content) => (true, content),
        Gitignore::Refused(message) => return Ok(Some(message)),
    };
    let (contents, changed) = gitignore::compute_gitignore(&content);
    if !existing || changed {
        write_file(directory, ".gitignore", existing, |file| {
            file.write_all(contents.as_bytes())
        })?;
    }
    Ok(None)
}

fn write_file(
    directory: &OwnedFd,
    name: &str,
    replace: bool,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let suffix = getrandom::u64().map_err(io::Error::other)?;
    let temporary = format!(".semctx-init-{suffix:016x}.tmp");
    let descriptor = openat(
        directory,
        temporary.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(0o644),
    )?;
    let result: io::Result<()> = (|| {
        let mut file = File::from(descriptor);
        write(&mut file)?;
        drop(file);
        if replace {
            renameat(directory, temporary.as_str(), directory, name)?;
        } else {
            linkat(
                directory,
                temporary.as_str(),
                directory,
                name,
                AtFlags::empty(),
            )?;
        }
        Ok(())
    })();
    if replace && result.is_ok() {
        return result;
    }
    let cleanup = unlinkat(directory, temporary.as_str(), AtFlags::empty());
    result.and_then(|()| cleanup.map_err(io::Error::from))
}
