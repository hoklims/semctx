use super::{INVALID_ARTIFACT, INVALID_INPUT, PlanResult, UNSUPPORTED, projection};
#[cfg(unix)]
use crate::anchored_local_read::open_nofollow_directory_chain;
#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, open, openat, statat};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
#[cfg(unix)]
use std::fs::{self, File};
use std::io;
#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{FileType, Observation, RequestedRoot};

const IGNORED: &[&str] = &[
    "node_modules",
    ".git",
    ".semctx",
    "dist",
    "build",
    "coverage",
    ".turbo",
    ".next",
];

const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_DEPTH: usize = 64;
const MAX_ENTRIES: usize = 8192;

fn record<T: PartialEq>(
    identities: &RefCell<BTreeMap<PathBuf, Option<T>>>,
    path: &Path,
    current: Option<T>,
) -> io::Result<()> {
    let mut observed = identities.borrow_mut();
    if observed.len() > MAX_ENTRIES || observed.get(path).is_some_and(|prior| prior != &current) {
        return Err(io::Error::other(
            "configuration plan inputs changed during observation",
        ));
    }
    observed.entry(path.to_owned()).or_insert(current);
    Ok(())
}

#[cfg(unix)]
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::DIRECTORY);

#[cfg(unix)]
struct Observation {
    root: OwnedFd,
    identities: RefCell<BTreeMap<PathBuf, Option<String>>>,
}

#[cfg(unix)]
fn identity(stat: &Stat) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}:{}",
        stat.st_dev,
        stat.st_ino,
        stat.st_mode,
        stat.st_size,
        stat.st_mtime,
        stat.st_mtime_nsec,
        stat.st_ctime,
        stat.st_ctime_nsec
    )
}

#[cfg(unix)]
impl Observation {
    fn open(path: &Path) -> io::Result<Self> {
        let root = open_nofollow_directory_chain(path)?
            .pop()
            .ok_or(io::Error::from(io::ErrorKind::InvalidInput))?;
        let root_identity = identity(&fstat(&root)?);
        Ok(Self {
            root,
            identities: RefCell::new(BTreeMap::from([(PathBuf::new(), Some(root_identity))])),
        })
    }

    fn observe(&self, path: &Path, stat: Option<Stat>) -> io::Result<()> {
        record(&self.identities, path, stat.as_ref().map(identity))
    }

    fn open_directory(&self, relative: &Path) -> io::Result<OwnedFd> {
        let mut directory = openat(&self.root, ".", DIRECTORY, Mode::empty())?;
        let mut path = PathBuf::new();
        if relative.components().count() > MAX_DEPTH {
            return Err(io::Error::other("configuration plan path depth exceeded"));
        }
        for component in relative.components() {
            let Component::Normal(segment) = component else {
                return Err(io::Error::from(io::ErrorKind::InvalidInput));
            };
            path.push(segment);
            directory = openat(&directory, segment, DIRECTORY, Mode::empty())?;
            self.observe(&path, Some(fstat(&directory)?))?;
        }
        Ok(directory)
    }

    fn metadata(&self, relative: &Path) -> io::Result<Option<FileType>> {
        let parent = self.open_directory(relative.parent().unwrap_or(Path::new("")))?;
        let name = relative.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        match statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => {
                let kind = FileType::from_raw_mode(stat.st_mode);
                self.observe(relative, Some(stat))?;
                Ok(Some(kind))
            }
            Err(rustix::io::Errno::NOENT) => {
                self.observe(relative, None)?;
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn entries(&self, relative: &Path) -> io::Result<Vec<String>> {
        let directory = self.open_directory(relative)?;
        let mut names = Vec::new();
        for entry in Dir::read_from(&directory)? {
            let entry = entry?;
            let name = entry.file_name().to_str().map_err(io::Error::other)?;
            if matches!(name, "." | "..") {
                continue;
            }
            if names.len() >= MAX_ENTRIES {
                return Err(io::Error::other(
                    "configuration plan directory entry limit exceeded",
                ));
            }
            names.push(name.to_owned());
        }
        self.observe(relative, Some(fstat(&directory)?))?;
        Ok(names)
    }

    fn read(&self, relative: &Path) -> io::Result<Vec<u8>> {
        let directory = self.open_directory(relative.parent().unwrap_or(Path::new("")))?;
        let name = relative.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let mut file = File::from(openat(
            &directory,
            name,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?);
        let stat = fstat(&file)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        self.observe(relative, Some(stat))?;
        let mut bytes = Vec::new();
        (&mut file)
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        self.observe(relative, Some(fstat(&file)?))?;
        Ok(bytes)
    }
}

fn read_fact(root: &Observation, path: &Path, invalid: &'static str) -> PlanResult<Vec<u8>> {
    root.read(path).map_err(|error| {
        #[cfg(unix)]
        if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
            return invalid;
        }
        if matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::InvalidInput
        ) {
            invalid
        } else {
            UNSUPPORTED
        }
    })
}

fn optional_metadata(root: &Observation, path: &Path) -> PlanResult<Option<FileType>> {
    root.metadata(path).map_err(|_| UNSUPPORTED)
}

fn abandoned(root: &Observation) -> PlanResult<Vec<String>> {
    let workspace = Path::new(".semctx");
    let Some(kind) = optional_metadata(root, workspace)? else {
        return Ok(vec![]);
    };
    if kind != FileType::Directory {
        return Err(INVALID_ARTIFACT);
    }
    let path = workspace.join("config-migrations");
    let Some(kind) = optional_metadata(root, &path)? else {
        return Ok(vec![]);
    };
    if kind != FileType::Directory {
        return Err(INVALID_ARTIFACT);
    }
    let mut names = vec![];
    for name in root.entries(&path).map_err(|_| UNSUPPORTED)? {
        let Some(suffix) = name.strip_prefix("prepare-") else {
            continue;
        };
        let (epoch, hex) = suffix.split_once('-').ok_or(INVALID_ARTIFACT)?;
        if epoch.len() < 13
            || !epoch.bytes().all(|b| b.is_ascii_digit())
            || hex.len() != 32
            || !hex
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            || optional_metadata(root, &path.join(&name))? != Some(FileType::Directory)
        {
            return Err(INVALID_ARTIFACT);
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}
fn proposal_path(input: &str) -> PlanResult<PathBuf> {
    if Path::new(input).has_root() {
        return Err(INVALID_INPUT);
    }
    let input = input.replace('\\', "/");
    let mut path = PathBuf::new();
    for component in Path::new(input.trim_start_matches('/')).components() {
        match component {
            Component::Normal(segment) => path.push(segment),
            Component::CurDir => (),
            Component::ParentDir if !path.pop() => return Err(INVALID_INPUT),
            Component::ParentDir => (),
            _ => return Err(INVALID_INPUT),
        }
    }
    if path.as_os_str().is_empty()
        || path == Path::new(".semctx/config.json")
        || path.starts_with(".semctx/config-migrations")
    {
        return Err(INVALID_INPUT);
    }
    #[cfg(windows)]
    windows::require_proposal_path(&path)?;
    Ok(path)
}
fn walk(
    root: &Observation,
    current: &Path,
    semantic: bool,
    paths: &mut Vec<String>,
) -> PlanResult<()> {
    for name in root.entries(current).map_err(|_| UNSUPPORTED)? {
        if !semantic && IGNORED.contains(&name.as_str()) {
            continue;
        }
        // A differently cased alias of the workspace or VCS metadata must
        // never turn those files into discovery candidates on Windows.
        #[cfg(windows)]
        if !semantic
            && IGNORED
                .iter()
                .any(|ignored| name.eq_ignore_ascii_case(ignored))
        {
            return Err(UNSUPPORTED);
        }
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(UNSUPPORTED);
        }
        let relative = current.join(&name);
        match optional_metadata(root, &relative)? {
            Some(FileType::Directory) => {
                if !semantic && optional_metadata(root, &relative.join(".git"))?.is_some() {
                    return Err(UNSUPPORTED);
                }
                walk(root, &relative, semantic, paths)?;
            }
            Some(FileType::RegularFile) => {
                if !semantic || name.ends_with(".sem") {
                    paths.push(relative.to_str().ok_or(UNSUPPORTED)?.replace('\\', "/"));
                }
            }
            _ => {
                return Err(if semantic {
                    INVALID_ARTIFACT
                } else {
                    UNSUPPORTED
                });
            }
        }
        if paths.len() > 4096 {
            return Err(UNSUPPORTED);
        }
    }
    Ok(())
}

fn authored(root: &Observation) -> PlanResult<Value> {
    let folder = Path::new(".semctx/semantic");
    let mut paths = vec![];
    if let Some(kind) = optional_metadata(root, folder)? {
        if kind != FileType::Directory {
            return Err(INVALID_ARTIFACT);
        }
        walk(root, folder, true, &mut paths)?;
    }
    paths.sort();
    paths.iter().map(|path| Ok(json!({
        "relPath": path, "status": "present", "digest": projection::digest(&read_fact(root, Path::new(path), INVALID_ARTIFACT)?)
    }))).collect::<Result<Vec<_>, _>>().map(Value::from)
}

fn verification(root: &Observation) -> PlanResult<Value> {
    let path = Path::new(".semctx/verification-state.json");
    if optional_metadata(root, path)?.is_none() {
        return Ok(json!({"present": false, "digest": null}));
    }
    Ok(
        json!({"present": true, "digest": projection::digest(&read_fact(root, path, INVALID_ARTIFACT)?)}),
    )
}

#[cfg(unix)]
struct RequestedRoot {
    path: PathBuf,
    cwd: Option<(PathBuf, OwnedFd)>,
}

#[cfg(unix)]
#[derive(PartialEq, Eq)]
struct RootBinding {
    canonical: PathBuf,
    directory: String,
    aliases: BTreeMap<PathBuf, String>,
}

#[cfg(unix)]
fn object_identity(stat: &Stat) -> String {
    format!("{}:{}:{}", stat.st_dev, stat.st_ino, stat.st_mode)
}

#[cfg(unix)]
fn aliases(path: &Path) -> io::Result<BTreeMap<PathBuf, String>> {
    let mut found = BTreeMap::new();
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component.as_os_str());
        let info = fs::symlink_metadata(&prefix)?;
        if info.file_type().is_symlink() {
            found.insert(
                prefix.clone(),
                format!(
                    "{}:{}:{}:{}",
                    info.dev(),
                    info.ino(),
                    info.ctime(),
                    info.ctime_nsec()
                ),
            );
        }
    }
    Ok(found)
}

#[cfg(unix)]
impl RequestedRoot {
    fn pin(path: Option<&Path>) -> io::Result<Self> {
        if let Some(path) = path.filter(|path| path.is_absolute()) {
            return Ok(Self {
                path: path.to_owned(),
                cwd: None,
            });
        }
        let current = open(".", DIRECTORY, Mode::empty())?;
        let location = std::env::current_dir()?;
        Ok(Self {
            path: path.map_or_else(|| location.clone(), |path| location.join(path)),
            cwd: Some((location, current)),
        })
    }

    fn require_cwd(&self) -> io::Result<()> {
        if let Some((location, pinned)) = &self.cwd {
            let actual = Observation::open(location)?;
            if object_identity(&fstat(pinned)?) != object_identity(&fstat(&actual.root)?) {
                return Err(io::Error::other(
                    "current directory path no longer identifies the pinned directory",
                ));
            }
        }
        Ok(())
    }

    fn binding(&self) -> io::Result<RootBinding> {
        let aliases = aliases(&self.path)?;
        let canonical = self.path.canonicalize()?;
        let info = fs::metadata(&self.path)?;
        if !info.is_dir() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        let directory = format!("{}:{}:{}", info.dev(), info.ino(), info.mode());
        Ok(RootBinding {
            canonical,
            directory,
            aliases,
        })
    }

    fn observe(&self) -> io::Result<(RootBinding, Observation)> {
        self.require_cwd()?;
        let initial = self.binding()?;
        let observed = Observation::open(&initial.canonical)?;
        if object_identity(&fstat(&observed.root)?) != initial.directory
            || self.binding()? != initial
        {
            return Err(io::Error::other(
                "requested repository root changed during admission",
            ));
        }
        self.require_cwd()?;
        Ok((initial, observed))
    }
}

fn verify_requested(
    request: &RequestedRoot,
    proposal: &str,
    before_first_open: impl FnOnce(),
    between_observations: impl FnOnce(),
) -> PlanResult<(u8, Value)> {
    let admitted = request.binding().map_err(|_| UNSUPPORTED)?;
    before_first_open();
    let (first_root, first) = request.observe().map_err(|_| UNSUPPORTED)?;
    if first_root != admitted {
        return Err(UNSUPPORTED);
    }
    let report_root = admitted
        .canonical
        .to_str()
        .ok_or(UNSUPPORTED)?
        .replace('\\', "/");
    let before = report(&first, &report_root, proposal)?;
    between_observations();
    let (second_root, second) = request.observe().map_err(|_| UNSUPPORTED)?;
    if second_root != admitted {
        return Err(UNSUPPORTED);
    }
    let after = report(&second, &report_root, proposal)?;
    let (final_root, _) = request.observe().map_err(|_| UNSUPPORTED)?;
    if final_root != admitted
        || before != after
        || *first.identities.borrow() != *second.identities.borrow()
    {
        return Err(UNSUPPORTED);
    }
    Ok(before)
}

#[cfg(test)]
fn verify_observation(
    root: &Path,
    proposal: &str,
    boundary: impl FnOnce(),
) -> PlanResult<(u8, Value)> {
    let requested = RequestedRoot::pin(Some(root)).map_err(|_| UNSUPPORTED)?;
    verify_requested(&requested, proposal, || {}, boundary)
}

fn report(root: &Observation, canonical: &str, proposal: &str) -> PlanResult<(u8, Value)> {
    let mut abandoned_names = vec![];
    let result = abandoned(root).and_then(|names| {
        abandoned_names = names;
        plan(root, proposal)
    });
    projection::report(canonical, result, abandoned_names)
}

fn plan(root: &Observation, proposal: &str) -> PlanResult<Value> {
    let before = read_fact(root, Path::new(".semctx/config.json"), INVALID_INPUT)?;
    let current = projection::parse_current(&before)?;
    let relative = proposal_path(proposal)?;
    let proposal_bytes = read_fact(root, &relative, INVALID_INPUT)?;
    let prepared = projection::prepare(&before, current, &proposal_bytes)?;
    let mut paths = Vec::new();
    walk(root, Path::new(""), false, &mut paths)?;
    paths.sort();
    let discovery = prepared.discover(&paths)?;
    for path in &discovery.read_paths {
        read_fact(root, Path::new(path), UNSUPPORTED)?;
    }
    Ok(prepared.finish(discovery, authored(root)?, verification(root)?))
}

pub(super) fn observe_plan(root: Option<&Path>, proposal: &str) -> PlanResult<(u8, Value)> {
    let request = RequestedRoot::pin(root).map_err(|_| UNSUPPORTED)?;
    #[cfg(unix)]
    if request.path.to_str().ok_or(UNSUPPORTED)?.contains('\\') {
        return Err(UNSUPPORTED);
    }
    verify_requested(&request, proposal, || {}, || {})
}

#[cfg(all(test, unix))]
mod tests;
