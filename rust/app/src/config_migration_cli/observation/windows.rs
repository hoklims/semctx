//! Windows file identities and bounded reads for the shared dry-run planner.
use super::{INVALID_INPUT, MAX_DEPTH, MAX_ENTRIES, MAX_FILE_BYTES, PlanResult, record};
use crate::anchored_local_read::windows::{
    InventoryEntry, admitted_repository_root, fixed_drive_identity, hold_inventory_entry,
    ordinary_component, read_bounded,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf, Prefix};

fn component(part: Component<'_>) -> io::Result<&str> {
    let Component::Normal(name) = part else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    name.to_str()
        .filter(|s| ordinary_component(s))
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

pub(super) fn require_proposal_path(path: &Path) -> PlanResult<()> {
    // Reject short-name aliases as well as case variants of the reserved paths.
    if path
        .components()
        .any(|part| !component(part).is_ok_and(|name| !name.contains('~')))
    {
        return Err(INVALID_INPUT);
    }
    let lower = path.to_str().ok_or(INVALID_INPUT)?.to_ascii_lowercase();
    let lower = Path::new(&lower);
    if lower == Path::new(".semctx/config.json") || lower.starts_with(".semctx/config-migrations") {
        return Err(INVALID_INPUT);
    }
    Ok(())
}

#[derive(PartialEq)]
pub(super) enum FileType {
    Directory,
    RegularFile,
}

pub(super) struct Observation {
    root: PathBuf,
    _anchors: Vec<File>,
    pub(super) identities: RefCell<BTreeMap<PathBuf, Option<InventoryEntry>>>,
}

impl Observation {
    fn directory(&self, relative: &Path) -> io::Result<Vec<File>> {
        let mut held = Vec::new();
        let mut path = PathBuf::new();
        for part in relative.components() {
            if held.len() == MAX_DEPTH {
                return Err(io::Error::other("configuration plan path depth exceeded"));
            }
            path.push(component(part)?);
            let (handle, entry) = hold_inventory_entry(&self.root.join(&path))?;
            if !entry.directory {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            record(&self.identities, &path, Some(entry))?;
            held.push(handle);
        }
        Ok(held)
    }

    pub(super) fn entries(&self, relative: &Path) -> io::Result<Vec<String>> {
        let _held = self.directory(relative)?;
        let path = self.root.join(relative);
        let mut names = Vec::new();
        for entry in path.read_dir()? {
            if names.len() == MAX_ENTRIES {
                return Err(io::Error::other(
                    "configuration plan directory entry limit exceeded",
                ));
            }
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| io::ErrorKind::InvalidInput)?;
            if !ordinary_component(&name) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            names.push(name);
        }
        record(
            &self.identities,
            relative,
            Some(hold_inventory_entry(&path)?.1),
        )?;
        Ok(names)
    }

    pub(super) fn metadata(&self, relative: &Path) -> io::Result<Option<FileType>> {
        let _held = self.directory(relative.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        component(
            relative
                .components()
                .next_back()
                .ok_or(io::ErrorKind::InvalidInput)?,
        )?;
        let entry = match hold_inventory_entry(&self.root.join(relative)) {
            Ok((_, entry)) => Some(entry),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let kind = entry.as_ref().map(|e| {
            if e.directory {
                FileType::Directory
            } else {
                FileType::RegularFile
            }
        });
        record(&self.identities, relative, entry)?;
        Ok(kind)
    }

    pub(super) fn read(&self, relative: &Path) -> io::Result<Vec<u8>> {
        let parent = relative.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let _held = self.directory(parent)?;
        let directories = parent
            .components()
            .map(component)
            .collect::<io::Result<Vec<_>>>()?;
        let name = component(
            relative
                .components()
                .next_back()
                .ok_or(io::ErrorKind::InvalidInput)?,
        )?;
        let path = self.root.join(relative);
        let (_leaf, entry) = hold_inventory_entry(&path)?;
        if entry.directory {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        record(&self.identities, relative, Some(entry))?;
        let bytes = read_bounded(&self.root, &directories, name, MAX_FILE_BYTES)
            .map_err(|_| io::Error::other("configuration plan read unavailable"))?
            .ok_or(io::ErrorKind::NotFound)?;
        record(
            &self.identities,
            relative,
            Some(hold_inventory_entry(&path)?.1),
        )?;
        Ok(bytes)
    }
}

pub(super) struct RequestedRoot {
    path: PathBuf,
    _cwd: Option<File>,
}

#[derive(PartialEq)]
pub(super) struct RootBinding {
    pub(super) canonical: PathBuf,
    chain: Vec<(u64, [u8; 16])>,
}

impl RequestedRoot {
    pub(super) fn pin(path: Option<&Path>) -> io::Result<Self> {
        let path = path.unwrap_or(Path::new("."));
        if path.is_absolute() {
            return Ok(Self {
                path: path.to_owned(),
                _cwd: None,
            });
        }
        if path
            .components()
            .any(|p| !matches!(p, Component::Normal(_) | Component::CurDir))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let (held, pin) = hold_inventory_entry(Path::new("."))?;
        let cwd = std::env::current_dir()?;
        if hold_inventory_entry(&cwd)?.1.id != pin.id {
            return Err(io::Error::other("working directory changed"));
        }
        Ok(Self {
            path: cwd.join(path),
            _cwd: Some(held),
        })
    }

    pub(super) fn binding(&self) -> io::Result<RootBinding> {
        self.observe().map(|(binding, _)| binding)
    }

    pub(super) fn observe(&self) -> io::Result<(RootBinding, Observation)> {
        let mut parts = self.path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let Prefix::Disk(drive) = prefix.kind() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if parts.next() != Some(Component::RootDir) || parts.any(|p| component(p).is_err()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let drive_id = fixed_drive_identity(drive).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut held = Vec::new();
        let mut chain = Vec::new();
        let mut entry = None;
        for path in self.path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let (file, state) = hold_inventory_entry(path)?;
            if !state.directory || (chain.is_empty() && state.id != drive_id) {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            chain.push(state.id);
            held.push(file);
            entry = Some(state);
        }
        let canonical = admitted_repository_root(&self.path).ok_or(io::ErrorKind::InvalidInput)?;
        let observed = Observation {
            root: canonical.clone(),
            _anchors: held,
            identities: RefCell::new(BTreeMap::from([(PathBuf::new(), entry)])),
        };
        Ok((RootBinding { canonical, chain }, observed))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{UNSUPPORTED, verify_observation};
    use std::fs;

    #[test]
    fn refuses_changed_inventory_and_same_byte_replacements_between_reads() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join(".semctx")).unwrap();
        let config = serde_json::json!({"version":1,"include":[],"exclude":[],"docsDirs":[],
            "migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[]});
        fs::write(root.join(".semctx/config.json"), config.to_string()).unwrap();
        let mut proposal = config;
        proposal["version"] = serde_json::json!(2);
        proposal["selectionMode"] = serde_json::json!("globs-v1");
        proposal["languages"] = serde_json::json!({"sql":"on"});
        let path = root.join("p.json");
        fs::write(&path, proposal.to_string()).unwrap();
        assert_eq!(verify_observation(root, "p.json", || {}).unwrap().0, 0);
        assert_eq!(
            verify_observation(root, "p.json", || {
                fs::rename(&path, root.join(".semctx/old.json")).unwrap();
                fs::write(&path, proposal.to_string()).unwrap();
            }),
            Err(UNSUPPORTED)
        );
        assert_eq!(
            verify_observation(root, "p.json", || {
                fs::write(root.join("new.sql"), "SELECT 1;").unwrap();
            }),
            Err(UNSUPPORTED)
        );
    }
}
