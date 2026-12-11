use std::fs;
use std::io::{self, Read};
use std::os::windows::fs::MetadataExt;
use std::path::Path;

use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde_json::{Value, json};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

use crate::anchored_local_read::windows::read_change_open_input;
use crate::control_explain_cli::control_error;
use crate::report_output::{OutputError, OutputIdentity, OutputParent, hold_published};

#[path = "cli.rs"]
mod cli;
pub(crate) use cli::run;
#[cfg(feature = "windows-mcp-change-open-proof")]
#[path = "agent.rs"]
mod agent;
#[cfg(feature = "windows-mcp-change-open-proof")]
pub(crate) use agent::valid_agent_shape;

const POLICY: &[u8] =
    b".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n";

#[cfg_attr(test, derive(Debug))]
pub(crate) enum PreflightError {
    Unsupported,
    Named { message: String, details: Value },
    Publication(io::Error),
}

#[cfg(feature = "windows-mcp-change-open-proof")]
pub(crate) fn open_agent(
    root: &Path,
    arguments: &Value,
    publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> Result<Value, PreflightError> {
    let agent::PreparedAgentChange {
        filename,
        text,
        contract,
    } = agent::prepare(arguments).ok_or(PreflightError::Unsupported)?;
    publish_first_mode(root, &filename, &text, Some(root), true, publish)?;
    Ok(contract)
}

fn refuse(code: &str, message: &str, details: Option<&Value>) -> i32 {
    control_error(code, message, details, 1)
}

fn unsupported_at(stage: &str, error: impl std::fmt::Debug) -> PreflightError {
    #[cfg(feature = "windows-change-open-admission-witness")]
    if matches!(
        std::env::var("SEMCTX_CHANGE_OPEN_PROOF_TRACE").as_deref(),
        Ok("1")
    ) {
        let detail = format!("{error:?}")
            .escape_debug()
            .take(192)
            .collect::<String>();
        eprintln!("Windows change-open admission {stage}: {detail}");
    }
    #[cfg(not(feature = "windows-change-open-admission-witness"))]
    let _ = (stage, error);
    PreflightError::Unsupported
}

fn publish_first(
    root: &Path,
    name: &str,
    source: &str,
    explicit_root: Option<&Path>,
) -> Result<(), PreflightError> {
    publish_first_mode(root, name, source, explicit_root, false, |publish| {
        publish()
    })
}

fn publish_first_mode(
    root: &Path,
    name: &str,
    source: &str,
    explicit_root: Option<&Path>,
    require_committed_empty: bool,
    before_first: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> Result<(), PreflightError> {
    use semctx_index_write::FirstIndexWorkspace;

    let explicit_anchor = explicit_root
        .map(|raw_root| {
            let anchor = FirstIndexWorkspace::from_root(raw_root)
                .map_err(|error| unsupported_at("root-anchor", error))?;
            if anchor.root_path() != root {
                return Err(unsupported_at("root-path", (root, anchor.root_path())));
            }
            Ok(anchor)
        })
        .transpose()?;
    check_entry(&root.join(".gitignore"), "file", true)?;
    for directory in [
        ".semctx",
        ".semctx/semantic",
        ".semctx/semantic/changes",
        ".semctx/working",
        ".semctx/semantic/targets",
    ] {
        check_entry(&root.join(directory), "directory", false)?;
    }
    for file in ["active-change.sem", "handoff.json", "handoff.md"] {
        check_entry(&root.join(".semctx/working").join(file), "file", false)?;
    }
    let root_anchor = match explicit_anchor {
        Some(anchor) => anchor,
        None => FirstIndexWorkspace::from_current_dir()
            .map_err(|error| unsupported_at("root-anchor", error))?,
    };
    if root_anchor.root_path() != root {
        return Err(unsupported_at("root-path", (root, root_anchor.root_path())));
    }
    let workspace = root.join(".semctx");
    let declaration_parent = workspace.join("semantic").join("changes");
    let working_parent = workspace.join("working");
    let changes = OutputParent::open(&declaration_parent)
        .map_err(|error| unsupported_at("declaration-parent", error))?;
    let working = OutputParent::open(&working_parent)
        .map_err(|error| unsupported_at("pointer-parent", error))?;
    let read = |directories: &[&str], name, limit| {
        read_change_open_input(root, directories, name, limit)
            .map_err(|error| unsupported_at(name, error))
            .ok()
            .flatten()
    };
    let config = read(&[".semctx"], "config.json", 1024 * 1024)
        .ok_or_else(|| unsupported_at("config-absent", ()))?;
    if !matches!(
        project_config(std::str::from_utf8(&config).map_err(|error| unsupported_at("config-utf8", error))?),
        ConfigProjection::Parsed(parsed) if parsed.version() == ConfigVersion::V1
    ) {
        return Err(unsupported_at("config-schema", ()));
    }
    let preflight = || {
        let gitignore_ok = match read(&[], ".gitignore", 1024 * 1024) {
            Some(bytes) => {
                bytes == POLICY
                    || std::str::from_utf8(&bytes).is_ok_and(|text| {
                        text.lines().any(|line| {
                            let trimmed = line.trim();
                            trimmed == ".semctx/"
                                || trimmed == ".semctx"
                                || trimmed == ".semctx/semctx.db"
                                || trimmed == ".semctx/working/"
                        })
                    })
            }
            None => false,
        };
        if !gitignore_ok
            || read(&[".semctx"], "config.json", 1024 * 1024).as_deref() != Some(&config)
        {
            return Err(unsupported_at("config-or-gitignore-policy", ()));
        }
        if require_committed_empty {
            semctx_index_publication::observe_empty_model(root)
                .map_err(|error| unsupported_at("empty-model", error))?;
            Ok(())
        } else {
            check_windows_semantic_entries(&root.join(".semctx/semantic"))
        }
    };
    let git = |args: &[&str]| {
        semctx_git_observation::git_object_output(root, args, 4096)
            .map_err(|error| unsupported_at(args[0], error))
    };
    if require_committed_empty {
        let tracked = git(&[
            "ls-files",
            "--error-unmatch",
            "--",
            ".gitignore",
            ".semctx/config.json",
        ])?;
        if !tracked.status.success() || !tracked.stderr.is_empty() {
            return Err(unsupported_at(
                "ls-files",
                (
                    tracked.status.code(),
                    String::from_utf8_lossy(&tracked.stderr),
                ),
            ));
        }
    }
    let declaration = format!(".semctx/semantic/changes/{name}");
    for (relative, expected) in [
        (declaration.as_str(), 1),
        (".semctx/working/active-change.sem", 0),
    ] {
        let output = git(&["check-ignore", "--no-index", "-q", "--", relative])?;
        if output.status.code() != Some(expected)
            || !output.stderr.is_empty()
            || !output.stdout.is_empty()
        {
            return Err(unsupported_at(
                "check-ignore",
                (
                    relative,
                    output.status.code(),
                    String::from_utf8_lossy(&output.stderr),
                ),
            ));
        }
    }
    if require_committed_empty {
        let first = semctx_verification_state_native::capture_clean_git_state(root)
            .map_err(|error| unsupported_at("clean-git", error))?;
        preflight()?;
        if semctx_verification_state_native::capture_clean_git_state(root)
            .map_err(|error| unsupported_at("clean-git", error))?
            != first
        {
            return Err(unsupported_at("clean-git-changed", ()));
        }
    }
    preflight()?;

    let validate = || {
        changes.revalidate()?;
        working.revalidate()?;
        if read(&[".semctx"], "config.json", 1024 * 1024).as_deref() != Some(&config)
            || read(&[], ".gitignore", POLICY.len() as u64).as_deref() != Some(POLICY)
        {
            return Err(io::Error::other("semantic workspace changed before publication").into());
        }
        Ok(())
    };
    let active = working_parent.join("active-change.sem");
    let declaration = declaration_parent.join(name);
    let identity = changes
        .publish_identified_with_cutoff(
            &declaration,
            source.as_bytes(),
            || {
                validate()?;
                match fs::symlink_metadata(&active) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                    Ok(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists).into()),
                    Err(error) => Err(error.into()),
                }
            },
            before_first,
        )
        .map_err(publication_error)?;
    publish_pointer(
        &working,
        &active,
        &declaration,
        identity,
        source.as_bytes(),
        validate,
    )
    .map_err(publication_error)
}

fn publish_pointer(
    working: &OutputParent,
    active: &Path,
    declaration: &Path,
    identity: OutputIdentity,
    source: &[u8],
    validate: impl Fn() -> Result<(), OutputError>,
) -> Result<(), OutputError> {
    validate()?;
    let held = hold_published(declaration, identity)?;
    let verify_declaration = || {
        let named = hold_published(declaration, identity)?;
        let mut bytes = Vec::new();
        named
            .take(source.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes != source {
            return Err(io::Error::other("published declaration changed").into());
        }
        Ok(())
    };
    verify_declaration()?;
    let result = working.publish(active, source, || {
        validate()?;
        verify_declaration()
    });
    drop(held);
    result
}

fn publication_error(error: OutputError) -> PreflightError {
    match error {
        OutputError::Io(error) => PreflightError::Publication(error),
        OutputError::Linked(path) => PreflightError::Publication(io::Error::other(format!(
            "linked semantic entry: {}",
            path.display()
        ))),
    }
}

fn check_windows_semantic_entries(directory: &Path) -> Result<(), PreflightError> {
    let entries = fs::read_dir(directory).map_err(|error| unsupported_at("semantic-dir", error))?;
    for entry in entries {
        let entry = entry.map_err(|error| unsupported_at("semantic-entry", error))?;
        let path = entry.path();
        let metadata =
            fs::symlink_metadata(&path).map_err(|error| unsupported_at("semantic-meta", error))?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(PreflightError::Named {
                message: "semantic model symlinks are unsupported".to_owned(),
                details: json!({ "path": path }),
            });
        }
        if metadata.is_dir() {
            check_windows_semantic_entries(&path)?;
        } else if !metadata.is_file() {
            return Err(PreflightError::Named {
                message: "semantic model entry must be a file".to_owned(),
                details: json!({ "path": path, "expected": "file" }),
            });
        }
    }
    Ok(())
}

fn check_entry(path: &Path, expected: &str, gitignore: bool) -> Result<(), PreflightError> {
    let entry = match fs::symlink_metadata(path) {
        Ok(entry) => entry,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(unsupported_at("entry-metadata", (path, error))),
    };
    let (message, details) = if entry.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        (
            if gitignore {
                "a linked .gitignore is unsupported"
            } else {
                "semantic model symlinks are unsupported"
            }
            .to_owned(),
            json!({"path":path}),
        )
    } else if (expected == "directory" && entry.is_dir()) || (expected == "file" && entry.is_file())
    {
        return Ok(());
    } else if gitignore {
        (
            ".gitignore must be a regular file".to_owned(),
            json!({"path":path}),
        )
    } else {
        (
            format!("semantic model entry must be a {expected}"),
            json!({"path":path, "expected":expected}),
        )
    };
    Err(PreflightError::Named { message, details })
}

#[cfg(test)]
mod tests {
    use super::{OutputError, OutputParent, fs, publish_pointer};

    enum DeclarationChange {
        Unchanged,
        Edited,
        Replaced,
    }

    #[cfg(feature = "windows-mcp-change-open-proof")]
    #[test]
    fn windows_agent_cutoff_after_staging_leaves_no_publication() {
        use std::{io, process::Command};

        use super::{POLICY, PreflightError, open_agent};
        use serde_json::json;

        let fixture = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let mut resolver = semctx_mcp_root::RepositoryRootResolver::new(None).unwrap();
        let root = resolver.resolve(fixture.path().to_str().unwrap()).unwrap();
        let workspace = root.join(".semctx");
        let changes = workspace.join("semantic").join("changes");
        let working = workspace.join("working");
        fs::create_dir_all(&changes).unwrap();
        fs::create_dir_all(&working).unwrap();
        let scaffold: std::collections::BTreeMap<String, String> = serde_json::from_slice(
            include_bytes!("../../../../packages/semantic-engine/src/scaffold-files.json"),
        )
        .unwrap();
        for (name, source) in scaffold {
            fs::write(workspace.join("semantic").join(name), source).unwrap();
        }
        semctx_index_publication::observe_empty_model(root).expect("canonical empty scaffold");
        fs::write(root.join(".gitignore"), POLICY).unwrap();
        fs::write(
            workspace.join("config.json"),
            include_bytes!("../../../../packages/core/src/config-defaults-v1.json"),
        )
        .unwrap();
        fs::write(
            root.join("fixture.sql"),
            "CREATE TABLE account (id integer);\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
        };
        git(&["init", "-qb", "main"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&[
            "add",
            "-f",
            ".gitignore",
            ".semctx/config.json",
            ".semctx/semantic",
            "fixture.sql",
        ]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "ordinary scaffold",
        ]);
        let input = json!({"repositoryRoot":root, "id":"account", "statement":"Account identity"});
        let declaration = changes.join("change.account.sem");
        let active = working.join("active-change.sem");
        let count = std::cell::Cell::new(0);
        let refused = open_agent(root, &input, |_| {
            count.set(count.get() + 1);
            let staged = fs::read_dir(&changes)
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(staged.len(), 1);
            assert!(
                staged[0]
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".semctx-report-")
            );
            assert!(!declaration.exists() && !active.exists());
            Err(io::Error::from(io::ErrorKind::Interrupted))
        });
        assert!(
            matches!(&refused, Err(PreflightError::Publication(error)) if error.kind() == io::ErrorKind::Interrupted),
            "expected the cutoff refusal after staging, got {refused:?}"
        );
        assert_eq!(count.get(), 1);
        assert_eq!(fs::read_dir(&changes).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&working).unwrap().count(), 0);
        let late_cancelled = std::cell::Cell::new(false);
        let opened = open_agent(root, &input, |publish| {
            count.set(count.get() + 1);
            assert!(!late_cancelled.get());
            publish()?;
            assert!(declaration.is_file() && !active.exists());
            late_cancelled.set(true);
            Ok(())
        })
        .expect("complete pointer publication after the first rename");
        assert!(late_cancelled.get());
        assert_eq!(opened["provenance"], "agent");
        assert_eq!(count.get(), 2);
        assert_eq!(fs::read(declaration).unwrap(), fs::read(active).unwrap());
    }

    #[test]
    fn published_declaration_identity_and_bytes_bind_pointer() {
        for change in [
            DeclarationChange::Unchanged,
            DeclarationChange::Edited,
            DeclarationChange::Replaced,
        ] {
            let fixture = tempfile::tempdir().unwrap();
            let root = fixture.path();
            let changes = root.join("changes");
            let working = root.join("working");
            fs::create_dir(&changes).unwrap();
            fs::create_dir(&working).unwrap();
            let changes_parent = OutputParent::open(&changes).unwrap();
            let working_parent = OutputParent::open(&working).unwrap();
            let declaration = changes.join("change.account.sem");
            let active = working.join("active-change.sem");
            let model = b"published declaration\n";
            let identity = changes_parent
                .publish_identified(&declaration, model, || Ok(()))
                .unwrap();
            assert_eq!(fs::read(&declaration).unwrap(), model);
            let held_original = changes.join("earlier.sem");
            let current = match change {
                DeclarationChange::Unchanged => model.as_slice(),
                DeclarationChange::Edited => {
                    let edited = b"ordinary editor update\n";
                    fs::write(&declaration, edited).unwrap();
                    edited.as_slice()
                }
                DeclarationChange::Replaced => {
                    fs::rename(&declaration, &held_original).unwrap();
                    fs::write(&declaration, model).unwrap();
                    model.as_slice()
                }
            };

            let result = publish_pointer(
                &working_parent,
                &active,
                &declaration,
                identity,
                model,
                || Ok(()),
            );
            match change {
                DeclarationChange::Unchanged => {
                    result.unwrap();
                    assert_eq!(fs::read(&active).unwrap(), model);
                    assert_eq!(working.read_dir().unwrap().count(), 1);
                }
                DeclarationChange::Edited | DeclarationChange::Replaced => {
                    let OutputError::Io(error) = result.unwrap_err() else {
                        panic!("expected declaration identity or byte refusal");
                    };
                    assert_eq!(error.to_string(), "published declaration changed");
                    assert!(working.read_dir().unwrap().next().is_none());
                }
            }
            assert_eq!(fs::read(&declaration).unwrap(), current);
            if matches!(change, DeclarationChange::Replaced) {
                assert_eq!(fs::read(held_original).unwrap(), model);
            }
        }
    }
}
