use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, open, openat, statat};
use rustix::io::Errno;
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde_json::{Value, json};

use crate::context_artifacts::publish_absent;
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
    let slug = id.strip_prefix("change.").unwrap_or(id);
    if slug.len() > 80
        || !slug
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || slug.ends_with('-')
        || !slug
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    {
        return None;
    }
    let statement = statement.to_str()?;
    if statement.is_empty()
        || statement != statement.trim()
        || statement.starts_with('-')
        || statement.chars().any(char::is_control)
    {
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
    publish_absent(&scaffold.changes, filename, text.as_bytes()).map_err(Publication)?;
    if !scaffold.current(root)
        || regular_text(&scaffold.workspace, "config.json", 1024 * 1024).as_deref()
            != Some(config.as_str())
    {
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
