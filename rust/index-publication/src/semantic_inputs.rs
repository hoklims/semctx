use crate::SealError;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::Path;

const MAX_FILE_BYTES: u64 = 64 * 1024;
const SCAFFOLD_FILES: &[&str] = &[
    "assumptions.sem",
    "changes",
    "decisions.sem",
    "evidence.sem",
    "goals.sem",
    "invariants.sem",
    "unknowns.sem",
];

#[derive(PartialEq, Eq)]
enum EmptySemanticInputs {
    Absent,
    Scaffold(Vec<Vec<u8>>),
}

pub(crate) fn require_empty_semantic_inputs(workspace: &Path) -> Result<(), SealError> {
    let capture = capture_empty_inputs(workspace)?;
    if capture != capture_empty_inputs(workspace)? {
        return Err(SealError::UnsupportedEvidence);
    }
    Ok(())
}

#[cfg(unix)]
pub struct TargetSemanticRead(targets::TargetOnly);

#[cfg(unix)]
impl TargetSemanticRead {
    pub fn observe(root: &Path) -> Result<Self, SealError> {
        let captured = targets::TargetOnly::read(&root.join(".semctx"))
            .ok_or(SealError::UnsupportedEvidence)?;
        let observed = Self(captured);
        if !observed.still_matches(root) {
            return Err(SealError::UnsupportedEvidence);
        }
        Ok(observed)
    }

    pub fn normalized_model(&self) -> serde_json::Value {
        serde_json::json!({"nodes":[],"changes":[],"refinementRelations":[]})
    }

    pub fn still_matches(&self, root: &Path) -> bool {
        targets::TargetOnly::read(&root.join(".semctx"))
            .is_some_and(|checked| self.0.matches(&checked))
    }
}

fn capture_empty_inputs(workspace: &Path) -> Result<EmptySemanticInputs, SealError> {
    require_directory(workspace)?;
    let semantic = workspace.join("semantic");
    let working = workspace.join("working");
    if absent(&semantic)? && absent(&working)? {
        return Ok(EmptySemanticInputs::Absent);
    }

    require_empty_directory(&working)?;
    require_directory(&semantic)?;
    let directory = fs::read_dir(&semantic).map_err(unsupported)?;
    let mut names = directory
        .take(SCAFFOLD_FILES.len() + 1)
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(unsupported)?;
    names.sort();
    if !names.iter().eq(SCAFFOLD_FILES.iter().copied()) {
        return Err(SealError::UnsupportedEvidence);
    }
    require_empty_directory(&semantic.join("changes"))?;
    let bytes = SCAFFOLD_FILES
        .iter()
        .filter(|name| **name != "changes")
        .map(|name| read_comments(&semantic.join(name)))
        .collect::<Result<_, _>>()?;
    Ok(EmptySemanticInputs::Scaffold(bytes))
}

fn read_comments(path: &Path) -> Result<Vec<u8>, SealError> {
    let allowed = |metadata: &Metadata| {
        ordinary(metadata) && metadata.is_file() && metadata.len() <= MAX_FILE_BYTES
    };
    let before = fs::symlink_metadata(path).map_err(unsupported)?;
    if !allowed(&before) {
        return Err(SealError::UnsupportedEvidence);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32,
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file: File = options.open(path).map_err(unsupported)?;
    let held = file.metadata().map_err(unsupported)?;
    if !allowed(&held) {
        return Err(SealError::UnsupportedEvidence);
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(unsupported)?;
    let after = fs::symlink_metadata(path).map_err(unsupported)?;
    if !allowed(&after)
        || bytes.len() as u64 != before.len()
        || bytes.len() as u64 != after.len()
        || !comments_only(&bytes)
    {
        return Err(SealError::UnsupportedEvidence);
    }
    Ok(bytes)
}

fn comments_only(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|text| {
        text.split('\n').all(|line| {
            let line = line.trim_matches(|character: char| {
                character == '\u{feff}' || character.is_whitespace() && character != '\u{0085}'
            });
            line.is_empty() || line.starts_with('#')
        })
    })
}

fn absent(path: &Path) -> Result<bool, SealError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) => Err(unsupported(error)),
    }
}

fn require_directory(path: &Path) -> Result<(), SealError> {
    let metadata = fs::symlink_metadata(path).map_err(unsupported)?;
    if ordinary(&metadata) && metadata.is_dir() {
        Ok(())
    } else {
        Err(SealError::UnsupportedEvidence)
    }
}

fn require_empty_directory(path: &Path) -> Result<(), SealError> {
    require_directory(path)?;
    if fs::read_dir(path).map_err(unsupported)?.next().is_none() {
        Ok(())
    } else {
        Err(SealError::UnsupportedEvidence)
    }
}

#[cfg(windows)]
fn ordinary(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

#[cfg(not(windows))]
fn ordinary(metadata: &Metadata) -> bool {
    !metadata.file_type().is_symlink()
}

fn unsupported<T>(_: T) -> SealError {
    SealError::UnsupportedEvidence
}

#[cfg(unix)]
mod empty_at;

#[cfg(unix)]
pub use empty_at::EmptySemanticRead;

#[cfg(unix)]
mod targets {
    use std::path::{Component, Path};

    use rustix::fd::OwnedFd;
    use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, open, openat, statat};
    use rustix::io::Errno;

    const DIRECTORY: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NOFOLLOW);
    const MAX_ENTRIES: usize = 256;

    #[derive(Debug)]
    pub(super) struct TargetOnly {
        workspace: Vec<OwnedFd>,
        entries: Vec<Entry>,
    }

    #[derive(Debug)]
    struct Entry {
        name: String,
        status: rustix::fs::Stat,
        descriptor: OwnedFd,
    }

    impl TargetOnly {
        pub(super) fn read(workspace: &Path) -> Option<Self> {
            let workspace = directory_chain(&std::path::absolute(workspace).ok()?)?;
            let directory = workspace.last()?;
            if !matches!(
                statat(directory, "working", AtFlags::SYMLINK_NOFOLLOW),
                Err(Errno::NOENT)
            ) {
                return None;
            }
            let mut entries = Vec::new();
            let semantic = child(directory, "semantic")??;
            let mut remaining = MAX_ENTRIES;
            let children = names(&semantic, &mut remaining)?;
            let [name] = children.as_slice() else {
                return None;
            };
            if name != "targets" {
                return None;
            }
            let targets = child(&semantic, name)??;
            capture_targets(targets, &mut remaining, &mut entries)?;
            entries.push(Entry::capture("semantic".into(), semantic)?);
            Some(Self { workspace, entries })
        }

        pub(super) fn matches(&self, current: &Self) -> bool {
            self.workspace.len() == current.workspace.len()
                && self
                    .workspace
                    .iter()
                    .zip(&current.workspace)
                    .all(|(before, after)| {
                        fstat(before)
                            .and_then(|before| fstat(after).map(|after| same_node(&before, &after)))
                            .unwrap_or(false)
                    })
                && self.entries.len() == current.entries.len()
                && self
                    .entries
                    .iter()
                    .zip(&current.entries)
                    .all(|(before, after)| before.matches(after))
        }
    }

    impl Entry {
        fn capture(name: String, descriptor: OwnedFd) -> Option<Self> {
            let status = fstat(&descriptor).ok()?;
            Some(Self {
                name,
                status,
                descriptor,
            })
        }

        fn matches(&self, current: &Self) -> bool {
            self.name == current.name
                && same_snapshot(&self.status, &current.status)
                && fstat(&self.descriptor).is_ok_and(|status| same_snapshot(&self.status, &status))
        }
    }

    fn capture_targets(
        targets: OwnedFd,
        remaining: &mut usize,
        entries: &mut Vec<Entry>,
    ) -> Option<()> {
        for id in names(&targets, remaining)? {
            if !safe_target_id(&id) {
                return None;
            }
            let target = child(&targets, &id)??;
            let prefix = format!("semantic/targets/{id}");
            for leaf in names(&target, remaining)? {
                entries.push(capture_revision(&target, &prefix, &leaf)?);
            }
            entries.push(Entry::capture(prefix, target)?);
        }
        entries.push(Entry::capture("semantic/targets".into(), targets)?);
        Some(())
    }

    fn capture_revision(target: &OwnedFd, prefix: &str, leaf: &str) -> Option<Entry> {
        if !revision_leaf(leaf) {
            return None;
        }
        let stat = statat(target, leaf, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_nlink != 1 {
            return None;
        }
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let descriptor = openat(target, leaf, flags, Mode::empty()).ok()?;
        let held = Entry::capture(format!("{prefix}/{leaf}"), descriptor)?;
        same_snapshot(&stat, &held.status).then_some(held)
    }

    fn child(parent: &OwnedFd, name: &str) -> Option<Option<OwnedFd>> {
        let before = match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(before) if FileType::from_raw_mode(before.st_mode) == FileType::Directory => before,
            Err(Errno::NOENT) => return Some(None),
            _ => return None,
        };
        let fd = openat(parent, name, DIRECTORY, Mode::empty()).ok()?;
        same_node(&before, &fstat(&fd).ok()?).then_some(Some(fd))
    }

    fn names(directory: &OwnedFd, remaining: &mut usize) -> Option<Vec<String>> {
        let mut names = Vec::new();
        for entry in Dir::read_from(directory).ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name().to_str().ok()?;
            if matches!(name, "." | "..") {
                continue;
            }
            *remaining = remaining.checked_sub(1)?;
            names.push(name.to_owned());
        }
        names.sort_unstable();
        Some(names)
    }

    fn safe_target_id(value: &str) -> bool {
        let alphanumeric =
            |character: u8| character.is_ascii_lowercase() || character.is_ascii_digit();
        value.bytes().next().is_some_and(alphanumeric)
            && value.bytes().last().is_some_and(alphanumeric)
            && value
                .bytes()
                .all(|byte| alphanumeric(byte) || matches!(byte, b'.' | b'-'))
    }

    fn revision_leaf(value: &str) -> bool {
        value
            .strip_prefix('r')
            .and_then(|suffix| suffix.strip_suffix(".target.json"))
            .is_some_and(|number| {
                number
                    .parse::<u64>()
                    .ok()
                    .filter(|parsed| (1..=9_007_199_254_740_991).contains(parsed))
                    .is_some_and(|parsed| number == parsed.to_string())
            })
    }

    fn directory_chain(path: &Path) -> Option<Vec<OwnedFd>> {
        let mut components = path.components();
        if components.next() != Some(Component::RootDir) {
            return None;
        }
        let mut descriptors = vec![open("/", DIRECTORY, Mode::empty()).ok()?];
        for component in components {
            let Component::Normal(name) = component else {
                return None;
            };
            let parent = descriptors.last()?;
            let directory = child(parent, name.to_str()?)??;
            descriptors.push(directory);
        }
        Some(descriptors)
    }

    fn same_node(before: &Stat, after: &Stat) -> bool {
        before.st_dev == after.st_dev && before.st_ino == after.st_ino
    }

    fn same_snapshot(before: &Stat, after: &Stat) -> bool {
        same_node(before, after)
            && before.st_nlink == after.st_nlink
            && before.st_size == after.st_size
            && before.st_mtime == after.st_mtime
            && before.st_mtime_nsec == after.st_mtime_nsec
            && before.st_ctime == after.st_ctime
            && before.st_ctime_nsec == after.st_ctime_nsec
    }
}

#[cfg(all(test, unix))]
mod target_model_tests {
    use super::*;
    use std::fs;

    #[test]
    fn target_directories_are_admitted_only_for_the_read() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join(".semctx");
        fs::create_dir_all(workspace.join("semantic/targets/target.fixture")).unwrap();
        let read = TargetSemanticRead::observe(&root).ok().unwrap();
        assert!(read.still_matches(&root));
        assert_eq!(
            require_empty_semantic_inputs(&workspace),
            Err(SealError::UnsupportedEvidence)
        );
    }

    #[test]
    fn retained_read_refuses_same_bytes_at_replaced_file_and_directory() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().canonicalize().unwrap();
        let root = parent.join("repo");
        let target = root.join(".semctx/semantic/targets/target.fixture");
        fs::create_dir_all(&target).unwrap();
        let leaf = target.join("r1.target.json");
        fs::write(&leaf, b"{}").unwrap();
        let first = TargetSemanticRead::observe(&root).ok().unwrap();
        assert!(first.still_matches(&root));

        let replacement = parent.join("replacement.json");
        fs::write(&replacement, b"{}").unwrap();
        fs::rename(replacement, &leaf).unwrap();
        assert!(!first.still_matches(&root));
        let second = TargetSemanticRead::observe(&root).ok().unwrap();
        assert!(second.still_matches(&root));

        fs::rename(&target, parent.join("previous-target")).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(&leaf, b"{}").unwrap();
        assert!(!second.still_matches(&root));
        assert!(TargetSemanticRead::observe(&root).is_ok());
    }
}
