use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, open, openat, statat};
use rustix::io::Errno;
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde_json::{Value, json};

use crate::context_artifacts::{publish_absent, publish_absent_if};
use crate::index_v2_shared::{color_enabled, paint};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const POLICY: &str = ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n";

mod cli;
pub(crate) use cli::run;
#[cfg(feature = "unix-mcp-change-open-proof")]
mod agent;
#[cfg(feature = "unix-mcp-change-open-proof")]
pub(crate) use agent::valid_agent_shape;

#[cfg(feature = "unix-mcp-change-open-proof")]
pub(crate) fn open_agent(
    root: &Path,
    arguments: &Value,
    cancelled: impl FnOnce() -> bool,
) -> Result<Value, PreflightError> {
    let agent::PreparedAgentChange {
        filename,
        text,
        contract,
    } = agent::prepare(arguments).ok_or(PreflightError::Unsupported)?;
    publish_first_mode(root, &filename, &text, true, |scaffold| {
        if !effective_policy(&scaffold.root) {
            return Err(io::Error::other(
                "semantic ignore policy changed before first publication",
            ));
        }
        if entry_type(&scaffold.working, "active-change.sem")
            .map_err(|_| io::Error::other("could not recheck active change pointer"))?
            .is_some()
        {
            return Err(io::Error::other(
                "active change appeared before first publication",
            ));
        }
        if cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "change open cancelled",
            ));
        }
        Ok(())
    })?;
    Ok(contract)
}

pub(crate) enum PreflightError {
    Unsupported,
    Named { message: String, details: Value },
    Publication(crate::context_artifacts::AbsentPublicationError),
}

fn refuse(code: &str, message: &str, details: Option<&Value>) -> i32 {
    let color = color_enabled();
    eprintln!("{} [{code}] {message}", paint("ERROR", 31, color));
    if let Some(details) = details {
        println!("{}", paint(&format!("{details:#}"), 2, color));
    }
    1
}

struct Scaffold {
    root: OwnedFd,
    workspace: OwnedFd,
    semantic: OwnedFd,
    changes: OwnedFd,
    working: OwnedFd,
}

impl Scaffold {
    fn open(root: &Path) -> Result<Self, PreflightError> {
        use PreflightError::Unsupported;
        let anchor = open(root, DIRECTORY, Mode::empty()).map_err(|_| Unsupported)?;
        let gitignore = entry_type(&anchor, ".gitignore")?;
        if gitignore == Some(FileType::Symlink) {
            return Err(PreflightError::Named {
                message: "a linked .gitignore is unsupported".to_owned(),
                details: json!({"path": root.join(".gitignore").to_str().ok_or(Unsupported)?}),
            });
        }
        if gitignore.is_some_and(|kind| kind != FileType::RegularFile) {
            return Err(PreflightError::Named {
                message: ".gitignore must be a regular file".to_owned(),
                details: json!({"path": root.join(".gitignore").to_str().ok_or(Unsupported)?}),
            });
        }
        if !effective_policy(&anchor) {
            return Err(Unsupported);
        }
        Self::open_semantic(root, anchor)
    }

    fn open_semantic(root: &Path, anchor: OwnedFd) -> Result<Self, PreflightError> {
        let workspace_path = root.join(".semctx");
        let workspace = semantic_directory(&anchor, root, ".semctx")?;
        let semantic = semantic_directory(&workspace, &workspace_path, "semantic")?;
        let semantic_path = workspace_path.join("semantic");
        let changes = semantic_directory(&semantic, &semantic_path, "changes")?;
        semantic_entry(&semantic, &semantic_path, "targets", FileType::Directory)?;
        let working = semantic_directory(&workspace, &workspace_path, "working")?;
        let working_path = workspace_path.join("working");
        for name in ["active-change.sem", "handoff.json", "handoff.md"] {
            semantic_entry(&working, &working_path, name, FileType::RegularFile)?;
        }
        Ok(Self {
            root: anchor,
            workspace,
            semantic,
            changes,
            working,
        })
    }

    fn config_matches(&self, expected: &str) -> bool {
        regular_text(&self.workspace, "config.json", 1024 * 1024).as_deref() == Some(expected)
    }

    fn require_before_first_link(&self, root: &Path, config: &str) -> io::Result<()> {
        if !self.current(root) || !self.config_matches(config) {
            return Err(io::Error::other(
                "semantic workspace changed before first publication",
            ));
        }
        Ok(())
    }

    fn current(&self, root: &Path) -> bool {
        let root_now = open(root, DIRECTORY, Mode::empty()).and_then(fstat);
        root_now.is_ok_and(|current| same_entry(fstat(&self.root), Ok(current)))
            && current_entry(&self.root, ".semctx", &self.workspace)
            && current_entry(&self.workspace, "semantic", &self.semantic)
            && current_entry(&self.semantic, "changes", &self.changes)
            && current_entry(&self.workspace, "working", &self.working)
    }
}

fn publish_first(root: &Path, filename: &str, text: &str) -> Result<(), PreflightError> {
    publish_first_mode(root, filename, text, false, |_| Ok(()))
}

fn publish_first_mode(
    root: &Path,
    filename: &str,
    text: &str,
    require_committed_empty: bool,
    before_first: impl FnOnce(&Scaffold) -> io::Result<()>,
) -> Result<(), PreflightError> {
    use PreflightError::{Publication, Unsupported};
    let scaffold = Scaffold::open(root)?;
    let config =
        regular_text(&scaffold.workspace, "config.json", 1024 * 1024).ok_or(Unsupported)?;
    if !matches!(project_config(&config), ConfigProjection::Parsed(parsed) if parsed.version() == ConfigVersion::V1)
    {
        return Err(Unsupported);
    }
    if require_committed_empty {
        let tracked = semctx_git_observation::git_object_output(
            root,
            &[
                "ls-files",
                "--error-unmatch",
                "--",
                ".gitignore",
                ".semctx/config.json",
            ],
            4096,
        )
        .map_err(|_| Unsupported)?;
        if !tracked.status.success() || !tracked.stderr.is_empty() {
            return Err(Unsupported);
        }
    }
    let declaration = format!(".semctx/semantic/changes/{filename}");
    if ignored(root, &declaration) != Some(false)
        || ignored(root, ".semctx/working/active-change.sem") != Some(true)
    {
        return Err(Unsupported);
    }
    if require_committed_empty {
        let first = semctx_verification_state_native::capture_clean_git_state(root)
            .map_err(|_| Unsupported)?;
        semctx_index_publication::observe_empty_model(root).map_err(|_| Unsupported)?;
        if semctx_verification_state_native::capture_clean_git_state(root)
            .map_err(|_| Unsupported)?
            != first
        {
            return Err(Unsupported);
        }
        semctx_index_publication::observe_empty_model(root).map_err(|_| Unsupported)?;
    } else {
        check_semantic_entries(&scaffold.semantic, &root.join(".semctx/semantic"))?;
    }
    if !effective_policy(&scaffold.root)
        || !scaffold.current(root)
        || regular_text(&scaffold.workspace, "config.json", 1024 * 1024).as_deref()
            != Some(config.as_str())
    {
        return Err(Unsupported);
    }
    publish_absent_if(&scaffold.changes, filename, text.as_bytes(), || {
        scaffold.require_before_first_link(root, &config)?;
        before_first(&scaffold)
    })
    .map_err(Publication)?;
    if !scaffold.current(root) || !scaffold.config_matches(&config) {
        return Err(Publication(
            io::Error::other("semantic workspace changed before active pointer publication").into(),
        ));
    }
    publish_absent(&scaffold.working, "active-change.sem", text.as_bytes()).map_err(Publication)
}

fn check_semantic_entries(directory: &OwnedFd, path: &Path) -> Result<(), PreflightError> {
    let mut entries = Vec::new();
    let cloned = openat(directory, ".", DIRECTORY, Mode::empty())
        .map_err(|_| PreflightError::Unsupported)?;
    let reader = rustix::fs::Dir::read_from(&cloned).map_err(|_| PreflightError::Unsupported)?;
    for entry in reader {
        let entry = entry.map_err(|_| PreflightError::Unsupported)?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let name = name.to_str().map_err(|_| PreflightError::Unsupported)?;
        entries.push(name.to_owned());
    }
    for name in entries {
        match entry_type(directory, &name)? {
            Some(FileType::Directory) => {
                let child = openat(directory, &name, DIRECTORY, Mode::empty())
                    .map_err(|_| PreflightError::Unsupported)?;
                check_semantic_entries(&child, &path.join(&name))?;
            }
            Some(FileType::RegularFile) => {}
            Some(kind) => {
                let entry_path = path.join(&name);
                let text = entry_path.to_str().ok_or(PreflightError::Unsupported)?;
                let (message, details) = if kind == FileType::Symlink {
                    (
                        "semantic model symlinks are unsupported".to_owned(),
                        json!({"path": text}),
                    )
                } else {
                    (
                        "semantic model entry must be a file".to_owned(),
                        json!({"path": text, "expected": "file"}),
                    )
                };
                return Err(PreflightError::Named { message, details });
            }
            None => {}
        }
    }
    Ok(())
}

pub(crate) fn publish_first_handoff(
    root: &Path,
    json: &str,
    markdown: &str,
) -> Result<(), PreflightError> {
    publish_first_handoff_with(root, markdown, |scaffold| {
        publish_absent(&scaffold.working, "handoff.json", json.as_bytes())
            .map_err(PreflightError::Publication)
    })
}

#[cfg(feature = "unix-mcp-legacy-handoff-proof")]
pub(crate) fn publish_first_handoff_cutoff(
    root: &Path,
    json: &str,
    markdown: &str,
    cutoff: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> Result<(), PreflightError> {
    use crate::context_artifacts::publish_absent_if_with_cutoff;
    publish_first_handoff_with(root, markdown, |scaffold| {
        if entry_type(&scaffold.working, "handoff.json")?.is_some()
            || entry_type(&scaffold.working, "handoff.md")?.is_some()
        {
            return Err(PreflightError::Unsupported);
        }
        publish_absent_if_with_cutoff(
            &scaffold.workspace,
            &scaffold.working,
            "handoff.json",
            json.as_bytes(),
            || {
                if semctx_index_publication::observe_empty_model(root).is_err()
                    || !scaffold.current(root)
                {
                    return Err(io::Error::other(
                        "handoff inputs changed before first publication",
                    ));
                }
                Ok(())
            },
            cutoff,
        )
        .map_err(PreflightError::Publication)
    })
}

#[cfg(all(test, feature = "unix-mcp-legacy-handoff-proof"))]
#[test]
fn legacy_handoff_cutoff_applies_only_to_the_first_file() -> io::Result<()> {
    use std::fs;
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let workspace = root.join(".semctx");
    let semantic = workspace.join("semantic");
    let working = workspace.join("working");
    fs::create_dir_all(semantic.join("changes"))?;
    fs::create_dir(&working)?;
    for item in [
        "assumptions",
        "decisions",
        "evidence",
        "goals",
        "invariants",
        "unknowns",
    ] {
        fs::write(semantic.join(format!("{item}.sem")), b"")?;
    }
    let publish = || {
        publish_first_handoff_cutoff(root, "{}\n", "# handoff\n", |publish| {
            assert!(!working.join("handoff.json").exists());
            assert!(!working.join("handoff.md").exists());
            publish()?;
            assert_eq!(fs::read(working.join("handoff.json"))?, b"{}\n");
            assert!(!working.join("handoff.md").exists());
            Ok(())
        })
    };
    let cancelled = publish_first_handoff_cutoff(root, "{}\n", "# handoff\n", |_| {
        Err(io::Error::from(io::ErrorKind::Interrupted))
    });
    assert!(matches!(cancelled, Err(PreflightError::Publication(
        crate::context_artifacts::AbsentPublicationError::Other(error)
    )) if error.kind() == io::ErrorKind::Interrupted));
    assert_eq!(fs::read_dir(&working)?.count(), 0);
    assert_eq!(fs::read_dir(&workspace)?.count(), 2);

    assert!(publish().is_ok());
    assert_eq!(fs::read(working.join("handoff.json"))?, b"{}\n");
    assert_eq!(fs::read(working.join("handoff.md"))?, b"# handoff\n");
    assert_eq!(fs::read_dir(&workspace)?.count(), 2);
    assert!(matches!(publish(), Err(PreflightError::Unsupported)));
    Ok(())
}

fn publish_first_handoff_with(
    root: &Path,
    markdown: &str,
    first: impl FnOnce(&Scaffold) -> Result<(), PreflightError>,
) -> Result<(), PreflightError> {
    use PreflightError::{Publication, Unsupported};
    let anchor = open(root, DIRECTORY, Mode::empty()).map_err(|_| Unsupported)?;
    let scaffold = Scaffold::open_semantic(root, anchor)?;
    semctx_index_publication::observe_empty_model(root).map_err(|_| Unsupported)?;
    if !scaffold.current(root) {
        return Err(Unsupported);
    }
    first(&scaffold)?;
    if !scaffold.current(root) {
        return Err(Publication(
            io::Error::other("handoff directory moved after JSON publication").into(),
        ));
    }
    publish_absent(&scaffold.working, "handoff.md", markdown.as_bytes()).map_err(Publication)
}

#[derive(Debug)]
pub(crate) enum ClosePublication {
    Unsupported,
    Replace(io::Error),
    StageIdentity {
        temporary: String,
        source: io::Error,
    },
    Cleanup {
        primary: Box<ClosePublication>,
        source: io::Error,
    },
    Clear(io::Error),
}

impl std::fmt::Display for ClosePublication {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => {
                formatter.write_str("verified close inputs changed before replacement")
            }
            Self::Replace(error) | Self::Clear(error) => error.fmt(formatter),
            Self::StageIdentity { temporary, source } => write!(
                formatter,
                "could not confirm the identity of staged {temporary}: {source}; inspect the temporary entry"
            ),
            Self::Cleanup { primary, source } => write!(
                formatter,
                "{primary}; could not safely clean up the staged contract: {source}"
            ),
        }
    }
}

fn remove_owned_close_stage(
    directory: &OwnedFd,
    name: &str,
    staged: &rustix::fs::Stat,
) -> io::Result<()> {
    use crate::anchored_local_read::same_node;
    use rustix::fs::unlinkat;

    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(actual) if same_node(staged, &actual) => {
            unlinkat(directory, name, AtFlags::empty()).map_err(Into::into)
        }
        Ok(_) => Err(io::Error::other(
            "staged contract entry changed and was retained",
        )),
        Err(Errno::NOENT) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) enum CloseStage {
    GitIgnored,
    #[cfg(feature = "unix-mcp-change-close-proof")]
    Local,
}

pub(crate) struct CloseTarget<'a> {
    pub(crate) filename: &'a str,
    pub(crate) versioned: &'a str,
    pub(crate) active: &'a str,
    pub(crate) stage: CloseStage,
}

pub(crate) fn publish_close(
    root: &Path,
    target: CloseTarget<'_>,
    replacement: &str,
    unchanged_model: impl FnOnce() -> bool,
    at_replacement: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> Result<(), ClosePublication> {
    use crate::anchored_local_read::{open_nofollow_directory_chain, same_snapshot};
    use ClosePublication::{Cleanup, Clear, Replace, StageIdentity, Unsupported};
    use rustix::fs::{renameat, unlinkat};
    use std::io::Write;

    const POINTER: &str = "active-change.sem";
    let CloseTarget {
        filename,
        versioned,
        active,
        stage,
    } = target;
    let anchor = open_nofollow_directory_chain(root)
        .map_err(|_| Unsupported)?
        .pop()
        .ok_or(Unsupported)?;
    let scaffold = Scaffold::open_semantic(root, anchor).map_err(|_| Unsupported)?;
    let stat = |directory: &OwnedFd, name: &str| statat(directory, name, AtFlags::SYMLINK_NOFOLLOW);
    let versioned_stat = stat(&scaffold.changes, filename).map_err(|_| Unsupported)?;
    let active_stat = stat(&scaffold.working, POINTER).map_err(|_| Unsupported)?;
    let unchanged =
        |directory: &OwnedFd, name: &str, expected: &str, initial: &rustix::fs::Stat| {
            stat(directory, name).is_ok_and(|value| same_snapshot(initial, &value))
                && regular_text(directory, name, 1024 * 1024).as_deref() == Some(expected)
                && stat(directory, name).is_ok_and(|value| same_snapshot(initial, &value))
        };
    let nonce = getrandom::u64().map_err(|error| Replace(io::Error::other(error)))?;
    let temporary = format!(".semctx-close-{nonce:016x}.tmp");
    if matches!(stage, CloseStage::GitIgnored)
        && ignored(root, &format!(".semctx/{temporary}")) != Some(true)
    {
        return Err(Unsupported);
    }
    let descriptor = openat(
        &scaffold.workspace,
        temporary.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(0o644),
    )
    .map_err(|error| Replace(error.into()))?;
    let mut file = File::from(descriptor);
    let temporary_stat = fstat(&file).map_err(|error| StageIdentity {
        temporary: temporary.clone(),
        source: error.into(),
    })?;
    let outcome = (|| {
        file.write_all(replacement.as_bytes()).map_err(Replace)?;
        let staged = fstat(&file).map_err(|error| Replace(error.into()))?;
        if !unchanged_model()
            || !scaffold.current(root)
            || !unchanged(&scaffold.working, POINTER, active, &active_stat)
            || !unchanged(&scaffold.changes, filename, versioned, &versioned_stat)
            || !unchanged(&scaffold.workspace, &temporary, replacement, &staged)
        {
            return Err(Unsupported);
        }
        at_replacement(&mut || {
            renameat(
                &scaffold.workspace,
                temporary.as_str(),
                &scaffold.changes,
                filename,
            )
            .map_err(Into::into)
        })
        .map_err(Replace)
    })();
    if let Err(primary) = outcome {
        return match remove_owned_close_stage(&scaffold.workspace, &temporary, &temporary_stat) {
            Ok(()) => Err(primary),
            Err(source) => Err(Cleanup {
                primary: Box::new(primary),
                source,
            }),
        };
    }
    let published = fstat(&file).map_err(|error| Clear(error.into()))?;
    if !scaffold.current(root)
        || !unchanged(&scaffold.changes, filename, replacement, &published)
        || !unchanged(&scaffold.working, POINTER, active, &active_stat)
    {
        return Err(Clear(io::Error::other(
            "active change pointer changed after verified contract replacement",
        )));
    }
    unlinkat(&scaffold.working, POINTER, AtFlags::empty()).map_err(|error| Clear(error.into()))
}

#[cfg(test)]
#[test]
fn verified_close_refuses_same_byte_active_pointer_replacement_before_rename() -> io::Result<()> {
    use std::{fs, process::Command};

    let temporary = tempfile::tempdir()?;
    let root = temporary.path().canonicalize()?;
    assert!(
        Command::new("git")
            .current_dir(&root)
            .args(["init", "-q"])
            .status()?
            .success()
    );
    fs::write(root.join(".gitignore"), POLICY)?;
    let workspace = root.join(".semctx");
    let changes = workspace.join("semantic/changes");
    let working = workspace.join("working");
    fs::create_dir_all(&changes)?;
    fs::create_dir_all(&working)?;
    let filename = "change.account.sem";
    let versioned = changes.join(filename);
    let active = working.join("active-change.sem");
    fs::write(&versioned, "before")?;
    fs::write(&active, "active")?;

    let result = publish_close(
        &root,
        CloseTarget {
            filename,
            versioned: "before",
            active: "active",
            stage: CloseStage::GitIgnored,
        },
        "after",
        || {
            fs::rename(&active, working.join("old-pointer")).unwrap();
            fs::write(&active, "active").unwrap();
            true
        },
        |publish| publish(),
    );
    assert!(matches!(result, Err(ClosePublication::Unsupported)));
    assert_eq!(fs::read_to_string(versioned)?, "before");
    assert_eq!(fs::read_to_string(active)?, "active");
    assert_eq!(fs::read_dir(workspace)?.count(), 2);
    Ok(())
}

#[cfg(test)]
#[test]
fn verified_close_retains_a_replacement_stage_and_reports_cleanup_failure() -> io::Result<()> {
    use std::{fs, process::Command};

    let temporary = tempfile::tempdir()?;
    let root = temporary.path().canonicalize()?;
    assert!(
        Command::new("git")
            .current_dir(&root)
            .args(["init", "-q"])
            .status()?
            .success()
    );
    fs::write(root.join(".gitignore"), POLICY)?;
    let workspace = root.join(".semctx");
    let changes = workspace.join("semantic/changes");
    let working = workspace.join("working");
    fs::create_dir_all(&changes)?;
    fs::create_dir_all(&working)?;
    let filename = "change.account.sem";
    let versioned = changes.join(filename);
    let active = working.join("active-change.sem");
    fs::write(&versioned, "before")?;
    fs::write(&active, "active")?;

    let mut staged = None;
    let result = publish_close(
        &root,
        CloseTarget {
            filename,
            versioned: "before",
            active: "active",
            stage: CloseStage::GitIgnored,
        },
        "after",
        || {
            let stage = fs::read_dir(&workspace)
                .unwrap()
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".semctx-close-")
                })
                .unwrap();
            fs::rename(&stage, working.join("moved-stage")).unwrap();
            fs::write(&stage, "after").unwrap();
            staged = Some(stage);
            false
        },
        |publish| publish(),
    );
    let outcome = result.unwrap_err();
    assert!(matches!(&outcome, ClosePublication::Cleanup { primary, .. }
        if matches!(primary.as_ref(), ClosePublication::Unsupported)));
    assert!(
        outcome
            .to_string()
            .contains("entry changed and was retained")
    );
    assert_eq!(fs::read_to_string(staged.unwrap())?, "after");
    assert_eq!(fs::read_to_string(versioned)?, "before");
    assert_eq!(fs::read_to_string(active)?, "active");
    Ok(())
}

fn ignored(root: &Path, path: &str) -> Option<bool> {
    let output = semctx_git_observation::git_object_output(
        root,
        &["check-ignore", "--no-index", "-q", "--", path],
        1024,
    )
    .ok()?;
    if !output.stderr.is_empty() || !output.stdout.is_empty() {
        return None;
    }
    match output.status.code()? {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

fn semantic_directory(
    parent: &OwnedFd,
    path: &Path,
    name: &str,
) -> Result<OwnedFd, PreflightError> {
    semantic_entry(parent, path, name, FileType::Directory)?;
    openat(parent, name, DIRECTORY, Mode::empty()).map_err(|_| PreflightError::Unsupported)
}

fn semantic_entry(
    parent: &OwnedFd,
    path: &Path,
    name: &str,
    expected: FileType,
) -> Result<(), PreflightError> {
    let Some(kind) = entry_type(parent, name)? else {
        return Ok(());
    };
    if kind == expected {
        return Ok(());
    }
    let path = path.join(name);
    let path = path.to_str().ok_or(PreflightError::Unsupported)?;
    let (message, details) = if kind == FileType::Symlink {
        (
            "semantic model symlinks are unsupported".to_owned(),
            json!({"path":path}),
        )
    } else {
        let expected = if expected == FileType::Directory {
            "directory"
        } else {
            "file"
        };
        (
            format!("semantic model entry must be a {expected}"),
            json!({"path":path,"expected":expected}),
        )
    };
    Err(PreflightError::Named { message, details })
}

fn entry_type(parent: &OwnedFd, name: &str) -> Result<Option<FileType>, PreflightError> {
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
        Err(Errno::NOENT) => Ok(None),
        Err(_) => Err(PreflightError::Unsupported),
    }
}

fn current_entry(parent: &OwnedFd, name: &str, expected: &OwnedFd) -> bool {
    same_entry(
        fstat(expected),
        statat(parent, name, AtFlags::SYMLINK_NOFOLLOW),
    )
}

fn same_entry(
    expected: rustix::io::Result<rustix::fs::Stat>,
    current: rustix::io::Result<rustix::fs::Stat>,
) -> bool {
    matches!((expected, current), (Ok(left), Ok(right)) if left.st_dev == right.st_dev && left.st_ino == right.st_ino)
}

fn effective_policy(root: &OwnedFd) -> bool {
    regular_text(root, ".gitignore", POLICY.len() as u64).as_deref() == Some(POLICY)
}

fn regular_text(directory: &OwnedFd, name: &str, max_bytes: u64) -> Option<String> {
    let descriptor = openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .ok()?;
    if FileType::from_raw_mode(fstat(&descriptor).ok()?.st_mode) != FileType::RegularFile {
        return None;
    }
    let mut buffer = String::new();
    File::from(descriptor)
        .take(max_bytes + 1)
        .read_to_string(&mut buffer)
        .ok()?;
    (buffer.len() as u64 <= max_bytes).then_some(buffer)
}

#[cfg(all(test, feature = "unix-mcp-change-open-proof"))]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, process::Command};

    #[test]
    fn cancellation_cutoff_is_after_staging_and_before_first_link() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join(".semctx");
        let changes = workspace.join("semantic/changes");
        let working = workspace.join("working");
        fs::create_dir_all(&changes).unwrap();
        fs::create_dir_all(&working).unwrap();
        fs::write(root.join(".gitignore"), POLICY).unwrap();
        fs::write(
            workspace.join("config.json"),
            include_str!("../../../packages/core/src/config-defaults-v1.json"),
        )
        .unwrap();
        for kind in [
            "assumptions",
            "decisions",
            "evidence",
            "goals",
            "invariants",
            "unknowns",
        ] {
            fs::write(workspace.join(format!("semantic/{kind}.sem")), "").unwrap();
        }
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&root)
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?} {output:?}");
        };
        git(&["init", "-qb", "main"]);
        git(&["config", "core.excludesfile", "/dev/null"]);
        git(&[
            "add",
            "-f",
            ".gitignore",
            ".semctx/config.json",
            ".semctx/semantic",
        ]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "ordinary scaffold",
        ]);
        let input = json!({"repositoryRoot": root, "id": "account", "statement": "Open the accounting change"});
        let destination = changes.join("change.account.sem");
        let pointer = working.join("active-change.sem");
        let inspect_staging = || {
            assert!(!destination.exists() && !pointer.exists());
            let mut staged = fs::read_dir(&changes).unwrap();
            let temporary = staged.next().unwrap().unwrap().path();
            assert!(staged.next().is_none());
            assert!(
                fs::read_to_string(temporary)
                    .unwrap()
                    .ends_with("provenance: agent\n")
            );
        };
        let scaffold = Scaffold::open(&root).ok().unwrap();
        let config_path = workspace.join("config.json");
        let captured = fs::read_to_string(&config_path).unwrap();
        let changed = format!("{captured}\n");
        let refused = publish_absent_if(
            &scaffold.changes,
            "change.account.sem",
            b"provenance: agent\n",
            || {
                inspect_staging();
                fs::write(&config_path, &changed)?;
                scaffold.require_before_first_link(&root, &captured)
            },
        );
        assert!(refused.is_err());
        assert_eq!(fs::read_to_string(&config_path).unwrap(), changed);
        assert_eq!(fs::read_dir(&changes).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&working).unwrap().count(), 0);
        fs::write(&config_path, &captured).unwrap();
        git(&["update-index", "--refresh"]);
        let cancelled = open_agent(&root, &input, || {
            inspect_staging();
            true
        });
        assert!(matches!(cancelled, Err(PreflightError::Publication(
            crate::context_artifacts::AbsentPublicationError::Other(error)
        )) if error.kind() == io::ErrorKind::Interrupted));
        assert_eq!(fs::read_dir(&changes).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&working).unwrap().count(), 0);

        let cancellation = Cell::new(false);
        let completed = open_agent(&root, &input, || {
            inspect_staging();
            let already_cancelled = cancellation.get();
            cancellation.set(true);
            already_cancelled
        });
        assert_eq!(completed.ok().unwrap()["provenance"], "agent");
        assert!(cancellation.get());
        assert_eq!(fs::read(&destination).unwrap(), fs::read(&pointer).unwrap());
        assert_eq!(fs::read_dir(&changes).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&working).unwrap().count(), 1);
    }
}
