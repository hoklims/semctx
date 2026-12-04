use std::path::{Path, PathBuf};

use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statat};
use rustix::io::Errno;
use semctx_cli_args::ParsedArgs;
use serde_json::json;

use crate::anchored_local_read::open_nofollow_directory_chain;

use super::platform::{Gitignore, observe_preset_gitignore};
use super::{Outcome, display_path, gitignore};

const PRESET: &str = "github-claude";
const FILES: [&str; 4] = [
    ".semctx/config.json",
    ".github/workflows/semctx.yml",
    ".claude/semctx.md",
    ".devcontainer/devcontainer.json",
];
const WORKSPACE: [(&str, FileType, &str); 5] = [
    (".semctx", FileType::Directory, "directory"),
    (".semctx/context-packs", FileType::Directory, "directory"),
    (".semctx/config.json", FileType::RegularFile, "file"),
    (".semctx/semctx.db", FileType::RegularFile, "file"),
    (
        ".semctx/verification-state.json",
        FileType::RegularFile,
        "file",
    ),
];
const LINKED: &str = "linked .semctx entries are unsupported";

pub(super) fn run(args: &ParsedArgs<'_>) -> Option<Outcome> {
    if args.positionals() != ["init"]
        || args.flag_string("preset") != Some(PRESET)
        || !args.flag_bool("dry-run")
        || !args.flag_bool("json")
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "root"
                    | "preset"
                    | "dry-run"
                    | "json"
                    | "force"
                    | "with-github-action"
                    | "with-claude-code"
                    | "with-devcontainer"
            )
        })
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        Some(_) => return None,
        None => std::env::current_dir().ok()?,
    };
    let absolute = std::path::absolute(&root).ok()?;
    let anchor = open_nofollow_directory_chain(&absolute).ok()?;
    let directory = anchor.last()?;
    for (path, expected, description) in WORKSPACE {
        match inspect(directory, path)? {
            Entry::Missing => {}
            Entry::Leaf(FileType::Symlink) => return Some(invalid(&root, path, LINKED)),
            Entry::Leaf(kind) if kind != expected => {
                return Some(Outcome::Invalid {
                    message: if description == "directory" {
                        "workspace entry must be a directory"
                    } else {
                        "workspace entry must be a file"
                    },
                    details: json!({"path": display_path(&root, path), "expected": description}),
                });
            }
            Entry::Leaf(_) => {}
            Entry::NonDirectoryAncestor => return None,
        }
    }

    let force = args.flag_bool("force");
    let file_count = if args.flag_bool("with-devcontainer") {
        4
    } else {
        3
    };
    let mut files = Vec::new();
    for path in &FILES[..file_count] {
        let action = match inspect(directory, path)? {
            Entry::Missing => "create",
            Entry::Leaf(FileType::RegularFile) if force => "overwrite",
            Entry::Leaf(FileType::RegularFile) => "skip-exists",
            Entry::Leaf(FileType::Symlink) => return Some(invalid(&absolute, path, LINKED)),
            Entry::Leaf(_) => {
                return Some(invalid(&root, path, "preset targets must be regular files"));
            }
            Entry::NonDirectoryAncestor => {
                let path = display_path(&root, path);
                let cause = format!(
                    "Error: ENOTDIR: not a directory, lstat '{}'",
                    path.to_str()?
                );
                return Some(Outcome::Invalid {
                    message: "preset target could not be inspected",
                    details: json!({"path": path, "cause": cause}),
                });
            }
        };
        files.push(json!({"path": path, "action": action}));
    }

    let action = match observe_preset_gitignore(directory).ok()? {
        Gitignore::Missing => "create",
        Gitignore::Existing(content) => {
            if gitignore::compute_gitignore(&content).1 {
                "update"
            } else {
                "present"
            }
        }
        Gitignore::Refused(message) => return Some(invalid(&root, ".gitignore", message)),
    };
    Some(Outcome::Preview(json!({
        "preset": PRESET, "dryRun": true, "force": force, "files": files,
        "gitignore": {"path": ".gitignore", "action": action},
    })))
}

enum Entry {
    Missing,
    Leaf(FileType),
    NonDirectoryAncestor,
}

fn inspect(root: &OwnedFd, path: &str) -> Option<Entry> {
    let mut components = path.split('/').peekable();
    let mut opened = None;
    while let Some(component) = components.next() {
        let directory = opened.as_ref().unwrap_or(root);
        let kind = match statat(directory, component, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => FileType::from_raw_mode(stat.st_mode),
            Err(Errno::NOENT) => return Some(Entry::Missing),
            Err(_) => return None,
        };
        if components.peek().is_none() {
            return Some(Entry::Leaf(kind));
        }
        match kind {
            FileType::Symlink => return None,
            FileType::Directory => {
                opened = Some(
                    openat(
                        directory,
                        component,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                    .ok()?,
                );
            }
            _ => return Some(Entry::NonDirectoryAncestor),
        }
    }
    None
}

fn invalid(root: &Path, path: &str, message: &'static str) -> Outcome {
    Outcome::Invalid {
        message,
        details: json!({"path": display_path(root, path)}),
    }
}
