use std::fs::{File, symlink_metadata};
use std::io::{self, ErrorKind};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::init::{WindowsRepositoryAnchor, open_windows_directory, publish_new_windows_file};

const REPARSE_POINT: u32 = 0x400;

#[derive(Debug)]
pub(crate) enum PreflightError {
    Unsupported,
    Named { message: String, details: Value },
    Publication(io::Error),
}

pub(super) fn publish_first_handoff(
    root: &Path,
    json: &str,
    markdown: &str,
) -> Result<(), PreflightError> {
    let scaffold = Scaffold::open(root)?;
    semctx_index_publication::observe_empty_model(scaffold.anchor.path())
        .map_err(|_| PreflightError::Unsupported)?;
    publish_new_windows_file(&scaffold.working, "handoff.json", json.as_bytes())
        .map_err(PreflightError::Publication)?;
    publish_new_windows_file(&scaffold.working, "handoff.md", markdown.as_bytes())
        .map_err(PreflightError::Publication)
}

struct Scaffold {
    anchor: WindowsRepositoryAnchor,
    working: PathBuf,
    _directories: [File; 4],
}

impl Scaffold {
    fn open(root: &Path) -> Result<Self, PreflightError> {
        use PreflightError::Unsupported;
        let anchor = WindowsRepositoryAnchor::open(root).map_err(|_| Unsupported)?;
        let workspace = anchor.path().join(".semctx");
        let reported_workspace = root.join(".semctx");
        let workspace_handle = directory(&workspace, &reported_workspace)?;
        let semantic = workspace.join("semantic");
        let reported_semantic = reported_workspace.join("semantic");
        let semantic_handle = directory(&semantic, &reported_semantic)?;
        let changes_handle = directory(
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
        let working_handle = directory(&working, &reported_working)?;
        for name in ["active-change.sem", "handoff.json", "handoff.md"] {
            entry(&working.join(name), &reported_working.join(name), false)?;
        }
        Ok(Self {
            anchor,
            working,
            _directories: [
                workspace_handle,
                semantic_handle,
                changes_handle,
                working_handle,
            ],
        })
    }
}

#[cfg(feature = "windows-mcp-legacy-handoff-proof")]
pub(super) fn publish_first_handoff_cutoff(
    root: &Path,
    json: &str,
    markdown: &str,
    cutoff: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> Result<(), PreflightError> {
    use crate::report_output::{OutputError, OutputParent};
    use PreflightError::{Publication, Unsupported};

    fn publication(error: OutputError) -> PreflightError {
        match error {
            OutputError::Io(error) => Publication(error),
            OutputError::Linked(path) => Publication(io::Error::other(format!(
                "handoff destination became a link: {}",
                path.display()
            ))),
        }
    }

    let scaffold = Scaffold::open(root)?;
    let workspace = scaffold.working.parent().ok_or(Unsupported)?;
    let stage_parent = OutputParent::open(workspace).map_err(|_| Unsupported)?;
    let destination = OutputParent::open(&scaffold.working).map_err(|_| Unsupported)?;
    let json_path = scaffold.working.join("handoff.json");
    let markdown_path = scaffold.working.join("handoff.md");
    semctx_index_publication::observe_empty_model(scaffold.anchor.path())
        .map_err(|_| Unsupported)?;
    destination
        .publish_from_parent_with_cutoff(
            &stage_parent,
            &json_path,
            json.as_bytes(),
            || {
                semctx_index_publication::observe_empty_model(scaffold.anchor.path()).map_err(
                    |_| io::Error::other("handoff inputs changed before first publication"),
                )?;
                Ok(())
            },
            cutoff,
        )
        .map_err(publication)?;
    destination
        .publish(&markdown_path, markdown.as_bytes(), || Ok(()))
        .map_err(publication)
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

#[cfg(all(test, feature = "windows-mcp-legacy-handoff-proof"))]
#[test]
fn windows_legacy_handoff_cutoff_applies_only_to_the_first_file() -> io::Result<()> {
    use std::{cell::Cell, fs};

    for (cancel_before, fail_second) in [(true, false), (false, false), (false, true)] {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        let workspace = root.join(".semctx");
        let semantic = workspace.join("semantic");
        let working = workspace.join("working");
        fs::create_dir_all(semantic.join("changes"))?;
        fs::create_dir(&working)?;
        for name in [
            "assumptions",
            "decisions",
            "evidence",
            "goals",
            "invariants",
            "unknowns",
        ] {
            fs::write(semantic.join(format!("{name}.sem")), b"")?;
        }
        let json = working.join("handoff.json");
        let markdown = working.join("handoff.md");
        let reached = Cell::new(false);
        let cancelled = Cell::new(cancel_before);
        let result = publish_first_handoff_cutoff(root, "{}\n", "# handoff\n", |publish| {
            assert!(!reached.replace(true));
            assert_eq!(fs::read_dir(&workspace)?.count(), 3);
            assert_eq!(fs::read_dir(&working)?.count(), 0);
            if cancelled.get() {
                return Err(io::Error::from(ErrorKind::Interrupted));
            }
            publish()?;
            cancelled.set(true);
            assert!(!markdown.exists());
            if fail_second {
                fs::write(&markdown, "incumbent")?;
            }
            Ok(())
        });

        assert!(reached.get(), "{result:?}");
        assert!(cancelled.get());
        assert_eq!(fs::read_dir(&workspace)?.count(), 2);
        if cancel_before {
            assert!(matches!(result, Err(PreflightError::Publication(error))
                if error.kind() == ErrorKind::Interrupted));
            assert_eq!(fs::read_dir(&working)?.count(), 0);
        } else {
            assert_eq!(fs::read(&json)?, b"{}\n");
            assert_eq!(fs::read_dir(&working)?.count(), 2);
            if fail_second {
                assert!(matches!(result, Err(PreflightError::Publication(error))
                    if error.kind() == ErrorKind::AlreadyExists));
                assert_eq!(fs::read(&markdown)?, b"incumbent");
            } else {
                assert!(result.is_ok(), "{result:?}");
                assert_eq!(fs::read(&markdown)?, b"# handoff\n");
            }
        }
    }
    Ok(())
}
