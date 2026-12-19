use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use super::bind_scope_shared::{ParsedInvocation, execute_invocation, parse_invocation};
use crate::readiness;

const INPUT_LIMIT: u64 = 1024 * 1024;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let invocation = match parse_invocation(&utf8)? {
        ParsedInvocation::Immediate(code) => return Some(code),
        ParsedInvocation::Ready(invocation) => invocation,
    };
    let root = if invocation.raw_root.is_absolute() {
        invocation.raw_root.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(invocation.raw_root)
    };
    if !root.is_absolute() || !readiness::ordinary_path(&root) {
        return None;
    }
    let located = locate_input(&root, invocation.raw_input)?;
    let bytes = read_input(&located)?;
    execute_invocation(&invocation, &root, &bytes, || {
        read_input(&located)
            .filter(|current| current == &bytes)
            .map(|_| ())
    })
}

struct InputRead {
    anchor: PathBuf,
    directories: Vec<String>,
    name: String,
}

fn locate_input(root: &Path, raw: &Path) -> Option<InputRead> {
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    if let Some(read) = components_under(root, &joined) {
        return Some(read);
    }
    if !raw.is_absolute() {
        return None;
    }
    let parent = raw
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())?;
    if !readiness::ordinary_path(parent) || !readiness::ordinary_path(raw) {
        return None;
    }
    let name = raw.file_name()?.to_str()?.to_owned();
    if name.is_empty() {
        return None;
    }
    Some(InputRead {
        anchor: parent.to_path_buf(),
        directories: Vec::new(),
        name,
    })
}

fn components_under(root: &Path, joined: &Path) -> Option<InputRead> {
    let relative = joined.strip_prefix(root).ok()?;
    let mut names = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => names.push(name.to_str()?.to_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let name = names.pop()?;
    if name.is_empty() {
        return None;
    }
    Some(InputRead {
        anchor: root.to_path_buf(),
        directories: names,
        name,
    })
}

fn read_input(input: &InputRead) -> Option<Vec<u8>> {
    let directories: Vec<&str> = input.directories.iter().map(String::as_str).collect();
    #[cfg(feature = "windows-change-open-preview")]
    let read = crate::anchored_local_read::windows::read_change_open_input(
        &input.anchor,
        &directories,
        &input.name,
        INPUT_LIMIT,
    );
    #[cfg(not(feature = "windows-change-open-preview"))]
    let read = crate::anchored_local_read::windows::read_bounded(
        &input.anchor,
        &directories,
        &input.name,
        INPUT_LIMIT,
    );
    read.ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_task_requires_a_task_id() {
        let code = run(&[
            OsString::from("control"),
            OsString::from("frame-task"),
            OsString::from("change.example"),
            OsString::from("--json"),
        ]);
        assert_eq!(code, Some(1));
    }

    #[test]
    fn short_name_input_stays_under_its_root() {
        let root = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\fixture");
        let raw = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\fixture\inputs\framing.json");
        let located = locate_input(root, raw).unwrap();
        assert_eq!(located.anchor, root);
        assert_eq!(located.directories, ["inputs"]);
        assert_eq!(located.name, "framing.json");
    }

    #[test]
    fn absolute_input_beside_the_repository_is_read_from_its_parent() {
        let root = Path::new(
            r"C:\Users\RUNNER~1\AppData\Local\Temp\semctx-continuity-demo-test-0a54xB\2-journey\fixture",
        );
        let raw = Path::new(
            r"C:\Users\RUNNER~1\AppData\Local\Temp\semctx-continuity-demo-test-0a54xB\2-journey\inputs\framing.json",
        );
        let located = locate_input(root, raw).unwrap();
        assert!(located.directories.is_empty());
        assert_eq!(located.name, "framing.json");
        assert_eq!(
            located.anchor,
            Path::new(
                r"C:\Users\RUNNER~1\AppData\Local\Temp\semctx-continuity-demo-test-0a54xB\2-journey\inputs"
            )
        );
    }

    #[test]
    fn parent_segment_outside_the_repository_is_refused() {
        let root = Path::new(r"C:\Users\RUNNER~1\AppData\Local\Temp\fixture");
        let raw = Path::new(r"..\other\framing.json");
        assert!(locate_input(root, raw).is_none());
    }
}
