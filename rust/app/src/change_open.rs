use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, open, openat, statat};
use rustix::io::Errno;
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde_json::{Value, json};

use crate::context_artifacts::{publish_absent, publish_absent_if};
use crate::index_read::{color_enabled, paint};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const POLICY: &str = ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n";

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let [change, open, id, flag, statement, rest @ ..] = args else {
        return None;
    };
    if change != "change" || open != "open" || flag != "--statement" {
        return None;
    }
    let lifecycle = match rest {
        [output] if output == "--json" => "active",
        [draft, output] if draft == "--draft" && output == "--json" => "draft",
        _ => return None,
    };
    let id = id.to_str()?;
    if [
        "goal.",
        "invariant.",
        "decision.",
        "assumption.",
        "unknown.",
        "evidence.",
        "proof.",
    ]
    .iter()
    .any(|prefix| id.starts_with(prefix))
    {
        return Some(refuse(
            "INVALID_TASK_INPUT",
            &format!("invalid change id: {id}"),
            None,
        ));
    }
    let slug = slug(id)?;
    let statement = statement.to_str()?;
    if !ordinary_statement(statement) {
        return None;
    }
    let root = std::env::current_dir().ok()?;
    let id = format!("change.{slug}");
    let filename = format!("{id}.sem");
    let relative = format!(".semctx/semantic/changes/{filename}");
    let path = root.join(&relative);
    let response = json!({
        "opened": id,
        "lifecycle": lifecycle,
        "file": path.to_str()?,
        "contract": {
            "id": id, "statement": statement, "lifecycle": lifecycle, "provenance": "author",
            "sourceRefs": [{"file": relative, "line": 1}],
            "serves": [], "preserves": [], "requiresEvidence": [], "openUnknowns": [],
            "repositoryLinks": [], "tags": [],
        },
    });
    let text = format!(
        "change {id}\n  statement: {statement}\n  status: {lifecycle}\n  provenance: author\n"
    );
    match publish_first(&root, &filename, &text) {
        Ok(()) => {
            println!("{response:#}");
            Some(0)
        }
        Err(PreflightError::Unsupported) => None,
        Err(PreflightError::Named { message, details }) => {
            Some(refuse("CONFIG_INVALID", &message, Some(&details)))
        }
        Err(PreflightError::Publication(error)) => {
            eprintln!("{} Error: {error}", paint("ERROR", 31, color_enabled()));
            Some(1)
        }
    }
}

fn slug(id: &str) -> Option<&str> {
    let slug = id.strip_prefix("change.").unwrap_or(id);
    (slug.len() <= 80
        && slug
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-')))
    .then_some(slug)
}

fn ordinary_statement(statement: &str) -> bool {
    !statement.is_empty()
        && statement == statement.trim()
        && !statement.starts_with('-')
        && !statement.chars().any(char::is_control)
}

#[cfg(feature = "unix-mcp-change-open-proof")]
pub(crate) fn valid_agent_shape(arguments: &Value) -> bool {
    let Some(input) = arguments.as_object() else {
        return false;
    };
    ["repositoryRoot", "id", "statement"]
        .into_iter()
        .all(|name| {
            input
                .get(name)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.is_empty())
        })
        && input.get("draft").is_none_or(Value::is_boolean)
        && [
            "serves",
            "preserves",
            "requires",
            "unknowns",
            "links",
            "tags",
        ]
        .into_iter()
        .all(|name| {
            input.get(name).is_none_or(|value| {
                value
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            })
        })
}

#[cfg(feature = "unix-mcp-change-open-proof")]
pub(crate) fn open_agent(
    root: &Path,
    arguments: &Value,
    cancelled: impl FnOnce() -> bool,
) -> Result<Value, PreflightError> {
    use PreflightError::Unsupported;
    let input = arguments.as_object().ok_or(Unsupported)?;
    for (name, value) in input {
        match name.as_str() {
            "repositoryRoot" | "id" | "statement" if value.is_string() => {}
            "draft" if value.is_boolean() => {}
            "serves" | "preserves" | "requires" | "unknowns" | "links" | "tags"
                if value.as_array().is_some_and(Vec::is_empty) => {}
            _ => return Err(Unsupported),
        }
    }
    let raw = input.get("id").and_then(Value::as_str).ok_or(Unsupported)?;
    let id = format!("change.{}", slug(raw).ok_or(Unsupported)?);
    let statement = input
        .get("statement")
        .and_then(Value::as_str)
        .filter(|value| {
            value.len() <= 512
                && ordinary_statement(value)
                && !value.contains(['\u{2028}', '\u{2029}', '\u{feff}'])
        })
        .ok_or(Unsupported)?;
    let lifecycle = if arguments["draft"] == true {
        "draft"
    } else {
        "active"
    };
    let filename = format!("{id}.sem");
    let relative = format!(".semctx/semantic/changes/{filename}");
    let contract = json!({
        "id": id, "statement": statement, "lifecycle": lifecycle, "provenance": "agent",
        "sourceRefs": [{"file": relative, "line": 1}],
        "serves": [], "preserves": [], "requiresEvidence": [], "openUnknowns": [],
        "repositoryLinks": [], "tags": [],
    });
    let text = format!(
        "change {id}\n  statement: {statement}\n  status: {lifecycle}\n  provenance: agent\n"
    );
    publish_first_if(root, &filename, &text, |scaffold| {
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
    publish_first_if(root, filename, text, |_| Ok(()))
}

fn publish_first_if(
    root: &Path,
    filename: &str,
    text: &str,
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
    let declaration = format!(".semctx/semantic/changes/{filename}");
    if ignored(root, &declaration) != Some(false)
        || ignored(root, ".semctx/working/active-change.sem") != Some(true)
    {
        return Err(Unsupported);
    }
    let first =
        semctx_verification_state_native::capture_clean_git_state(root).map_err(|_| Unsupported)?;
    semctx_index_publication::observe_empty_model(root).map_err(|_| Unsupported)?;
    if semctx_verification_state_native::capture_clean_git_state(root).map_err(|_| Unsupported)?
        != first
        || !effective_policy(&scaffold.root)
        || !scaffold.current(root)
        || regular_text(&scaffold.workspace, "config.json", 1024 * 1024).as_deref()
            != Some(config.as_str())
    {
        return Err(Unsupported);
    }
    semctx_index_publication::observe_empty_model(root).map_err(|_| Unsupported)?;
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

pub(crate) fn publish_first_handoff(
    root: &Path,
    json: &str,
    markdown: &str,
) -> Result<(), PreflightError> {
    use PreflightError::{Publication, Unsupported};
    let anchor = open(root, DIRECTORY, Mode::empty()).map_err(|_| Unsupported)?;
    let scaffold = Scaffold::open_semantic(root, anchor)?;
    semctx_index_publication::observe_empty_model(root).map_err(|_| Unsupported)?;
    if !scaffold.current(root) {
        return Err(Unsupported);
    }
    publish_absent(&scaffold.working, "handoff.json", json.as_bytes()).map_err(Publication)?;
    if !scaffold.current(root) {
        return Err(Publication(
            io::Error::other("handoff directory moved after JSON publication").into(),
        ));
    }
    publish_absent(&scaffold.working, "handoff.md", markdown.as_bytes()).map_err(Publication)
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
