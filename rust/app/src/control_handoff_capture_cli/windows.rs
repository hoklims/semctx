use std::path::{Component, Path, PathBuf};

use crate::anchored_local_read::windows::{
    InheritedDirectory, admitted_repository_root, read_bounded, read_change_open_input,
};
use crate::report_output::OutputParent;

const LIMIT: u64 = 1024 * 1024;

pub(super) struct Invocation {
    pub(super) root: PathBuf,
    pub(super) input: PathBuf,
    pub(super) bytes: Option<Vec<u8>>,
    _root: OutputParent,
}

impl Invocation {
    pub(super) fn read(root: &Path, input: &Path) -> Option<Self> {
        let cwd = if root == Path::new(".") {
            Some(InheritedDirectory::open().ok()?)
        } else {
            if !root.is_absolute() || !crate::readiness::ordinary_path(root) {
                return None;
            }
            None
        };
        let root = cwd
            .as_ref()
            .map_or(root, InheritedDirectory::root)
            .to_owned();
        let root = admitted_repository_root(&root)?;
        let held = OutputParent::open(&root).ok()?;
        let (input, bytes) = if input.is_absolute() {
            if cwd.is_some() || !crate::readiness::ordinary_path(input) {
                return None;
            }
            let bytes =
                read_change_open_input(input.parent()?, &[], input.file_name()?.to_str()?, LIMIT)
                    .ok()?;
            (input.to_owned(), bytes)
        } else {
            let components = input
                .components()
                .map(|component| match component {
                    Component::Normal(name) => name.to_str(),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            let (name, directories) = components.split_last()?;
            let bytes = match cwd {
                Some(cwd) => cwd.read_bounded(directories, name, LIMIT),
                None => read_bounded(&root, directories, name, LIMIT),
            }
            .ok()?;
            (root.join(input), bytes)
        };
        held.revalidate().ok()?;
        Some(Self {
            root,
            input,
            bytes,
            _root: held,
        })
    }
}
