use super::gitignore::compute_gitignore;
use super::{Outcome, completed, git_top_level, init_report, workspace_refusal};
#[cfg(feature = "native-only")]
use super::{SetupScaffoldPhase, SetupSemanticConflict};
use std::error::Error;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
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
    mut progress: Option<&mut dyn FnMut(SetupScaffoldPhase)>,
) -> io::Result<()> {
    let repository = Repository::open(root)?;
    if repository.entry(".git")? != Some(Entry::Directory)
        || !git_top_level(repository.path()).is_some_and(|path| repository.matches_git_root(&path))
        || repository.entry(".semctx")?.is_some()
        || !same_gitignore(&repository, scaffold.gitignore_before)?
    {
        return Err(io::Error::other(
            "setup inputs changed before scaffold publication",
        ));
    }
    validate_publication()?;
    if let Some(notify) = progress.as_deref_mut() {
        notify(SetupScaffoldPhase::Started);
    }
    let workspace = repository.create_workspace(scaffold.policy, false)?;
    if let Some(notify) = progress {
        notify(SetupScaffoldPhase::Configured);
        match fs::symlink_metadata(workspace.directory.join("semantic")) {
            Ok(metadata) => match entry_kind(&metadata) {
                Entry::Directory => (),
                Entry::Reparse => return Err(io::Error::other(SetupSemanticConflict::Linked)),
                _ => return Err(io::Error::other(SetupSemanticConflict::NotDirectory)),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    publish_semantic_templates(&workspace.directory, scaffold.templates)?;
    if !same_gitignore(&repository, scaffold.gitignore_before)? {
        return Err(io::Error::other(".gitignore changed during setup"));
    }
    if let Some(contents) = scaffold.gitignore_after {
        let directory = repository.path();
        if scaffold.gitignore_before.is_some() {
            let mut temporary = tempfile::Builder::new()
                .prefix(".semctx-setup-")
                .tempfile_in(directory)?;
            temporary.write_all(contents.as_bytes())?;
            temporary
                .persist(directory.join(".gitignore"))
                .map_err(|error| error.error)?;
        } else {
            publish_new(directory, ".gitignore", contents.as_bytes())?;
        }
    }
    Ok(())
}

#[cfg(feature = "native-only")]
fn publish_semantic_templates(workspace: &Path, templates: &[(String, String)]) -> io::Result<()> {
    let semantic = workspace.join("semantic");
    ensure_windows_dir(&semantic)?;
    let _semantic_handle = open_directory(&semantic)?;
    ensure_windows_dir(&semantic.join("changes"))?;
    ensure_windows_dir(&workspace.join("working"))?;
    for (name, contents) in templates {
        if fs::symlink_metadata(semantic.join(name))
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            publish_new(&semantic, name, contents.as_bytes())?;
        }
    }
    Ok(())
}

#[cfg(feature = "native-only")]
fn ensure_windows_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if entry_kind(&metadata) != Entry::Directory {
                return Err(io::Error::other(format!(
                    "{} must be a directory",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(path),
        Err(error) => Err(error),
    }
}

#[cfg(feature = "native-only")]
pub(crate) fn semantic_scaffold(
    root: &Path,
    templates: &[(String, String)],
    dry_run: bool,
) -> Option<super::SemanticScaffoldOutcome> {
    use super::SemanticScaffoldOutcome::{Completed, Failed, LinkedWorkspace};
    let repository = Repository::open(root).ok()?;
    let workspace_exists = match repository.entry(".semctx").ok()? {
        Some(Entry::Reparse) => return Some(LinkedWorkspace),
        Some(Entry::Directory) => true,
        Some(_) => return None,
        None => false,
    };
    if workspace_exists {
        let workspace = repository.path().join(".semctx");
        for (path, expected) in [
            (workspace.join("semantic"), Entry::Directory),
            (workspace.join("working"), Entry::Directory),
            (workspace.join("semantic").join("changes"), Entry::Directory),
        ] {
            match fs::symlink_metadata(&path) {
                Ok(metadata) => match entry_kind(&metadata) {
                    Entry::Reparse => return Some(LinkedWorkspace),
                    actual if actual == expected => {}
                    _ => return None,
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
        for (name, _) in templates {
            match fs::symlink_metadata(workspace.join("semantic").join(name)) {
                Ok(metadata) => match entry_kind(&metadata) {
                    Entry::Reparse => return Some(LinkedWorkspace),
                    Entry::File => {}
                    _ => return None,
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
    }
    let existing = match repository.entry(".gitignore").ok()? {
        None => None,
        Some(Entry::File) => {
            let mut file = repository.open_gitignore().ok()?;
            if entry_kind(&file.metadata().ok()?) != Entry::File {
                return None;
            }
            let mut contents = String::new();
            (&mut file)
                .take(GITIGNORE_LIMIT + 1)
                .read_to_string(&mut contents)
                .ok()?;
            if contents.len() as u64 > GITIGNORE_LIMIT {
                return None;
            }
            Some((file, contents))
        }
        Some(_) => return None,
    };
    let (contents, changed) =
        compute_gitignore(existing.as_ref().map_or("", |(_, contents)| contents));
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
        let workspace = repository.path().join(".semctx");
        ensure_windows_dir(&workspace)?;
        let _workspace_handle = open_directory(&workspace)?;
        publish_semantic_templates(&workspace, templates)?;
        if existing.is_none() {
            publish_new(repository.path(), ".gitignore", contents.as_bytes())?;
        }
        Ok(())
    })();
    Some(match result {
        Ok(()) => Completed(action),
        Err(error) => Failed(error),
    })
}

#[cfg(feature = "native-only")]
fn same_gitignore(repository: &Repository, expected: Option<&str>) -> io::Result<bool> {
    let Some(expected) = expected else {
        return Ok(repository.entry(".gitignore")?.is_none());
    };
    if repository.entry(".gitignore")? != Some(Entry::File) {
        return Ok(false);
    }
    let file = repository.open_gitignore()?;
    if entry_kind(&file.metadata()?) != Entry::File {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    file.take(GITIGNORE_LIMIT + 1).read_to_end(&mut bytes)?;
    Ok(bytes == expected.as_bytes())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Directory,
    File,
    Reparse,
    Other,
}

pub(crate) struct Repository {
    root: PathBuf,
    _directories: Vec<File>,
}

enum Gitignore {
    Create(String),
    Keep { _handle: File },
    Refused(&'static str),
}

struct Workspace {
    directory: PathBuf,
    _handle: File,
}

impl Workspace {
    fn database_path(&self) -> PathBuf {
        self.directory.join("semctx.db")
    }
}

impl Repository {
    pub(crate) fn open(root: &Path) -> io::Result<Self> {
        if !ordinary_components(root) || root.has_root() && !root.is_absolute() {
            return Err(invalid_path());
        }
        let absolute = std::path::absolute(root)?;
        if !ordinary_components(&absolute) || !absolute.is_absolute() {
            return Err(invalid_path());
        }
        let ancestors: Vec<_> = absolute.ancestors().collect();
        let directories = ancestors
            .into_iter()
            .rev()
            .map(open_directory)
            .collect::<io::Result<Vec<_>>>()?;
        let root = normal_drive_path(absolute.canonicalize()?)?;
        Ok(Self {
            root,
            _directories: directories,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.root
    }

    fn entry(&self, leaf: &str) -> io::Result<Option<Entry>> {
        match fs::symlink_metadata(self.root.join(leaf)) {
            Ok(metadata) => Ok(Some(entry_kind(&metadata))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn target_exists(&self, leaf: &str) -> bool {
        self.root.join(leaf).exists()
    }

    fn matches_git_root(&self, observed: &Path) -> bool {
        observed
            .canonicalize()
            .and_then(normal_drive_path)
            .is_ok_and(|path| path == self.root)
    }

    fn open_gitignore(&self) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(self.root.join(".gitignore"))
    }

    fn plan_gitignore(&self) -> io::Result<Option<Gitignore>> {
        let gitignore = match self.entry(".gitignore")? {
            None => Gitignore::Create(compute_gitignore("").0),
            Some(Entry::Reparse) => Gitignore::Refused("a linked .gitignore is unsupported"),
            Some(Entry::File) => {
                let mut file = self.open_gitignore()?;
                match entry_kind(&file.metadata()?) {
                    Entry::File => {
                        let mut bytes = Vec::new();
                        (&mut file)
                            .take(GITIGNORE_LIMIT + 1)
                            .read_to_end(&mut bytes)?;
                        if bytes.len() as u64 > GITIGNORE_LIMIT {
                            return Ok(None);
                        }
                        let source = String::from_utf8(bytes).map_err(io::Error::other)?;
                        if compute_gitignore(&source).1 {
                            return Ok(None);
                        }
                        Gitignore::Keep { _handle: file }
                    }
                    Entry::Reparse => Gitignore::Refused("a linked .gitignore is unsupported"),
                    _ => Gitignore::Refused(".gitignore must be a regular file"),
                }
            }
            Some(_) => Gitignore::Refused(".gitignore must be a regular file"),
        };
        Ok(Some(gitignore))
    }

    fn create_workspace(&self, disk_policy: &str, already: bool) -> io::Result<Workspace> {
        let directory = self.root.join(".semctx");
        if !already {
            fs::create_dir(&directory)?;
        }
        let handle = open_directory(&directory)?;
        let context_packs = directory.join("context-packs");
        match fs::symlink_metadata(&context_packs) {
            Ok(meta) if entry_kind(&meta) == Entry::Directory => {}
            Ok(_) => return Err(invalid_path()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&context_packs)?
            }
            Err(error) => return Err(error),
        }
        let config_path = directory.join("config.json");
        match fs::symlink_metadata(&config_path) {
            Ok(meta) if entry_kind(&meta) != Entry::File => return Err(invalid_path()),
            Ok(_) => publish_replace(&directory, "config.json", disk_policy.as_bytes())?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                publish_new(&directory, "config.json", disk_policy.as_bytes())?
            }
            Err(error) => return Err(error),
        }
        Ok(Workspace {
            directory,
            _handle: handle,
        })
    }

    fn apply_gitignore(&self, plan: Gitignore) -> io::Result<Option<&'static str>> {
        match plan {
            Gitignore::Create(contents) => {
                publish_new(&self.root, ".gitignore", contents.as_bytes())?;
                Ok(None)
            }
            Gitignore::Keep { .. } => Ok(None),
            Gitignore::Refused(message) => Ok(Some(message)),
        }
    }
}

pub(super) fn run(root: &Path, json: bool) -> Option<Outcome> {
    let repository = Repository::open(root).ok()?;
    if !matches!(repository.entry(".git"), Ok(Some(Entry::Directory)))
        || !repository.matches_git_root(&git_top_level(repository.path())?)
    {
        return None;
    }
    let already = match repository.entry(".semctx").ok()? {
        Some(Entry::Reparse) => return Some(workspace_refusal(root, true)),
        Some(Entry::Directory) => true,
        Some(_) => return Some(workspace_refusal(root, false)),
        None => false,
    };
    let plan = repository.plan_gitignore().ok()??;
    let (disk_policy, payload) = init_report(root, repository.path(), already, |name| {
        repository.target_exists(name)
    })?;
    let result = initialize(&repository, &disk_policy, plan, already);
    Some(completed(root, json, payload, result))
}

fn initialize(
    repository: &Repository,
    disk_policy: &str,
    plan: Gitignore,
    already: bool,
) -> Result<Option<&'static str>, Box<dyn Error>> {
    let workspace = repository.create_workspace(disk_policy, already)?;
    let database = workspace.database_path();
    match fs::symlink_metadata(&database) {
        Ok(meta) if entry_kind(&meta) == Entry::File => {}
        Ok(_) => return Err(invalid_path().into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            semctx_index_write::initialize_pristine_index(&database)?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(repository.apply_gitignore(plan)?)
}

fn invalid_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "native init requires an ordinary local path",
    )
}

fn ordinary_components(path: &Path) -> bool {
    path.components().all(|component| match component {
        Component::Prefix(prefix) => {
            path.is_absolute() && matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        Component::Normal(name) => name
            .to_str()
            .is_some_and(|name| !name.ends_with(['.', ' ']) && !name.contains([':', '/', '\0'])),
        Component::ParentDir => false,
        _ => true,
    })
}

fn entry_kind(metadata: &Metadata) -> Entry {
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Entry::Reparse
    } else if metadata.is_dir() {
        Entry::Directory
    } else if metadata.is_file() {
        Entry::File
    } else {
        Entry::Other
    }
}

pub(crate) fn open_directory(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if entry_kind(&file.metadata()?) != Entry::Directory {
        return Err(invalid_path());
    }
    Ok(file)
}

fn normal_drive_path(canonical: PathBuf) -> io::Result<PathBuf> {
    let mut components = canonical.components();
    match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) => Ok(canonical),
            Prefix::VerbatimDisk(drive) => {
                let mut path = PathBuf::from(format!("{}:\\", char::from(drive)));
                for component in components {
                    if let Component::Normal(name) = component {
                        path.push(name);
                    }
                }
                Ok(path)
            }
            _ => Err(invalid_path()),
        },
        _ => Err(invalid_path()),
    }
}

pub(crate) fn publish_new(directory: &Path, leaf: &str, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = tempfile::Builder::new()
        .prefix(".semctx-init-")
        .tempfile_in(directory)?;
    temporary.write_all(bytes)?;
    temporary
        .persist_noclobber(directory.join(leaf))
        .map(|_| ())
        .map_err(|error| error.error)
}

fn publish_replace(directory: &Path, leaf: &str, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = tempfile::Builder::new()
        .prefix(".semctx-init-")
        .tempfile_in(directory)?;
    temporary.write_all(bytes)?;
    temporary
        .persist(directory.join(leaf))
        .map(|_| ())
        .map_err(|error| error.error)
}
