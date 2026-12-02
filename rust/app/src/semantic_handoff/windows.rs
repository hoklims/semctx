use std::fs::{File, symlink_metadata};
use std::io::{self, ErrorKind};
use std::os::windows::fs::MetadataExt;
use std::path::Path;

use serde_json::{Value, json};

use crate::init::{WindowsRepositoryAnchor, open_windows_directory, publish_new_windows_file};

const REPARSE_POINT: u32 = 0x400;

pub(super) enum PreflightError {
    Unsupported,
    Named { message: String, details: Value },
    Publication(io::Error),
}

pub(super) fn publish_first_handoff(
    root: &Path,
    json: &str,
    markdown: &str,
) -> Result<(), PreflightError> {
    use PreflightError::{Publication, Unsupported};
    let anchor = WindowsRepositoryAnchor::open(root).map_err(|_| Unsupported)?;
    let workspace = anchor.path().join(".semctx");
    let reported_workspace = root.join(".semctx");
    let _workspace = directory(&workspace, &reported_workspace)?;
    let semantic = workspace.join("semantic");
    let reported_semantic = reported_workspace.join("semantic");
    let _semantic = directory(&semantic, &reported_semantic)?;
    let _changes = directory(
        &semantic.join("changes"),
        &reported_semantic.join("changes"),
    )?;
    entry(
        &semantic.join("targets"),
        &reported_semantic.join("targets"),
        true,
    )?;
    let working = workspace.join("working");
    let reported_working = reported_workspace.join("working");
    let _working = directory(&working, &reported_working)?;
    for name in ["active-change.sem", "handoff.json", "handoff.md"] {
        entry(&working.join(name), &reported_working.join(name), false)?;
    }
    semctx_index_publication::observe_empty_model(anchor.path()).map_err(|_| Unsupported)?;
    publish_new_windows_file(&working, "handoff.json", json.as_bytes()).map_err(Publication)?;
    publish_new_windows_file(&working, "handoff.md", markdown.as_bytes()).map_err(Publication)
}

fn directory(path: &Path, reported_path: &Path) -> Result<File, PreflightError> {
    entry(path, reported_path, true)?;
    open_windows_directory(path).map_err(|_| PreflightError::Unsupported)
}

fn entry(path: &Path, reported_path: &Path, directory: bool) -> Result<(), PreflightError> {
    use PreflightError::{Named, Unsupported};
    let metadata = match symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(Unsupported),
    };
    let path = reported_path.to_str().ok_or(Unsupported)?;
    if metadata.file_type().is_symlink() {
        return Err(Named {
            message: "semantic model symlinks are unsupported".to_owned(),
            details: json!({"path": path}),
        });
    }
    if metadata.file_attributes() & REPARSE_POINT != 0 {
        return Err(Unsupported);
    }
    if directory && metadata.is_dir() || !directory && metadata.is_file() {
        return Ok(());
    }
    let expected = if directory { "directory" } else { "file" };
    Err(Named {
        message: format!("semantic model entry must be a {expected}"),
        details: json!({"path": path, "expected": expected}),
    })
}
