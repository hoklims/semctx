#[path = "init/gitignore.rs"]
mod gitignore;

use rustix::fd::OwnedFd;
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, fstat, linkat, mkdirat, open, openat, renameat, statat,
    unlinkat,
};
use rustix::io::Errno;
use serde_json::{Value, json};
use std::error::Error;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const DEFAULT_POLICY: &str = include_str!("../../../packages/core/src/config-defaults-v1.json");
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);
const GITIGNORE_LIMIT: u64 = 1024 * 1024;
const DETECTION: &[(&str, &[&str], &str)] = &[
    ("typescript", &["tsconfig.json"], "TypeScript config :"),
    ("python", &["pyproject.toml"], "Python manifest   :"),
    ("packageJson", &["package.json"], "package.json      :"),
    ("docs", &["docs"], "docs/             :"),
    ("migrations", &["migrations"], "migrations/       :"),
    (
        "tests",
        &["test", "tests", "__tests__"],
        "tests             :",
    ),
];

pub(crate) enum Outcome {
    Initialized {
        payload: Value,
        json: bool,
    },
    Invalid {
        message: &'static str,
        details: Value,
    },
    Failed(String),
}

impl Outcome {
    pub(crate) fn write(self) -> i32 {
        match self {
            Self::Initialized {
                payload,
                json: true,
            } => {
                println!("{payload:#}");
                0
            }
            Self::Initialized {
                payload,
                json: false,
            } => {
                let root = payload["root"].as_str().unwrap_or_default();
                println!("{} initialised .semctx/ at {root}", paint("OK", 32));
                println!("\n{}", paint("Detected", 1));
                for (key, _, label) in DETECTION {
                    let status = if payload["detected"][key] == true {
                        paint("yes", 32)
                    } else {
                        paint("no", 2)
                    };
                    println!("  {label} {status}");
                }
                println!("\n{}", paint("Next: semctx index", 2));
                0
            }
            Self::Invalid { message, details } => {
                eprintln!("{} [CONFIG_INVALID] {message}", paint("ERROR", 31));
                println!("{}", paint(&format!("{details:#}"), 2));
                1
            }
            Self::Failed(message) => {
                eprintln!("{} Error: {message}", paint("ERROR", 31));
                1
            }
        }
    }
}

fn paint(text: &str, code: u8) -> String {
    if std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<Outcome> {
    let utf8: Vec<_> = args.iter().map(|arg| arg.to_str()).collect::<Option<_>>()?;
    let parsed = semctx_cli_args::parse_args(&utf8);
    if parsed.positionals() != ["init"]
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let root = match parsed.flag_string("root") {
        Some(path) if !path.is_empty() && !path.starts_with('-') => PathBuf::from(path),
        Some(_) => return None,
        None => std::env::current_dir().ok()?,
    };
    let received_root = root.to_str()?;
    let directory = open(&root, DIRECTORY, Mode::empty()).ok()?;
    let repository_root = root.canonicalize().ok()?;
    if !ordinary_git_root(&repository_root, &directory) {
        return None;
    }

    match entry_type(&directory, ".semctx").ok()? {
        Some(FileType::Symlink) => {
            return Some(Outcome::Invalid {
                message: "linked .semctx entries are unsupported",
                details: json!({"path": display_path(&root, ".semctx")}),
            });
        }
        Some(FileType::Directory) => return None,
        Some(_) => {
            return Some(Outcome::Invalid {
                message: "workspace entry must be a directory",
                details: json!({"path": display_path(&root, ".semctx"), "expected": "directory"}),
            });
        }
        None => {}
    }

    let _ = observe_gitignore(&directory).ok()?;
    let policy = serde_json::from_str::<Value>(DEFAULT_POLICY).ok()?;
    let disk_policy = format!("{policy:#}\n");
    let mut config = serde_json::Map::new();
    config.insert(
        "repositoryRoot".to_owned(),
        json!(repository_root.to_str()?),
    );
    config.extend(policy.as_object()?.clone());
    let detected: serde_json::Map<_, _> = DETECTION
        .iter()
        .map(|(key, names, _)| {
            let exists = names
                .iter()
                .any(|name| statat(&directory, *name, AtFlags::empty()).is_ok());
            ((*key).to_owned(), json!(exists))
        })
        .collect();
    let payload = json!({
        "initialized": true,
        "alreadyInitialized": false,
        "root": received_root,
        "detected": detected,
        "config": config,
    });
    let outcome = match initialize(&directory, &disk_policy) {
        Ok(Some(message)) => Outcome::Invalid {
            message,
            details: json!({"path": display_path(&root, ".gitignore")}),
        },
        Ok(None) => Outcome::Initialized {
            payload,
            json: parsed.flag_bool("json"),
        },
        Err(error) => Outcome::Failed(error.to_string()),
    };
    Some(outcome)
}

fn display_path(root: &Path, leaf: &str) -> PathBuf {
    let mut joined = PathBuf::new();
    for component in root.join(leaf).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match joined.components().next_back() {
                Some(Component::Normal(_)) => {
                    joined.pop();
                }
                Some(Component::RootDir) => {}
                _ => joined.push(component.as_os_str()),
            },
            _ => joined.push(component.as_os_str()),
        }
    }
    joined
}

fn ordinary_git_root(root: &Path, directory: &OwnedFd) -> bool {
    if !matches!(entry_type(directory, ".git"), Ok(Some(FileType::Directory))) {
        return false;
    }
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .args(["--no-optional-locks", "rev-parse", "--show-toplevel"]);
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper == "GIT" || upper.starts_with("GIT_") || upper.starts_with("GCM_") {
            command.env_remove(name);
        }
    }
    let Ok(result) = command.output() else {
        return false;
    };
    result.status.success()
        && result.stderr.is_empty()
        && std::str::from_utf8(&result.stdout)
            .ok()
            .and_then(|path| path.strip_suffix('\n'))
            .is_some_and(|path| Path::new(path) == root)
        && open(root, DIRECTORY, Mode::empty())
            .ok()
            .and_then(|opened| fstat(&opened).ok())
            .zip(fstat(directory).ok())
            .is_some_and(|(current, original)| {
                (current.st_dev, current.st_ino) == (original.st_dev, original.st_ino)
            })
}

fn entry_type(directory: &OwnedFd, name: &str) -> io::Result<Option<FileType>> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(FileType::from_raw_mode(stat.st_mode))),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

enum Gitignore {
    Missing,
    Existing(String),
    Refused(&'static str),
}

fn observe_gitignore(directory: &OwnedFd) -> io::Result<Gitignore> {
    match entry_type(directory, ".gitignore")? {
        None => return Ok(Gitignore::Missing),
        Some(FileType::Symlink) => {
            return Ok(Gitignore::Refused("a linked .gitignore is unsupported"));
        }
        Some(FileType::RegularFile) => {}
        Some(_) => return Ok(Gitignore::Refused(".gitignore must be a regular file")),
    }
    let fd = openat(
        directory,
        ".gitignore",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    if FileType::from_raw_mode(fstat(&fd)?.st_mode) != FileType::RegularFile {
        return Ok(Gitignore::Refused(".gitignore must be a regular file"));
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(GITIGNORE_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > GITIGNORE_LIMIT {
        return Err(io::Error::other(".gitignore exceeds native init scope"));
    }
    String::from_utf8(bytes)
        .map(Gitignore::Existing)
        .map_err(io::Error::other)
}

fn initialize(
    directory: &OwnedFd,
    disk_policy: &str,
) -> Result<Option<&'static str>, Box<dyn Error>> {
    let scratch = tempfile::tempdir()?;
    let destination = scratch.path().join("semctx.db");
    semctx_index_write::initialize_pristine_index(&destination)?;
    let mut database = File::open(destination)?;

    let folder_mode = Mode::from_bits_truncate(0o777);
    mkdirat(directory, ".semctx", folder_mode)?;
    let workspace = openat(directory, ".semctx", DIRECTORY, Mode::empty())?;
    mkdirat(&workspace, "context-packs", folder_mode)?;
    write_file(&workspace, "config.json", false, |file| {
        file.write_all(disk_policy.as_bytes())
    })?;
    write_file(&workspace, "semctx.db", false, |file| {
        io::copy(&mut database, file).map(|_| ())
    })?;

    let (existing, content) = match observe_gitignore(directory)? {
        Gitignore::Missing => (false, String::new()),
        Gitignore::Existing(content) => (true, content),
        Gitignore::Refused(message) => return Ok(Some(message)),
    };
    let (contents, changed) = gitignore::compute_gitignore(&content);
    if !existing || changed {
        write_file(directory, ".gitignore", existing, |file| {
            file.write_all(contents.as_bytes())
        })?;
    }
    Ok(None)
}

fn write_file(
    directory: &OwnedFd,
    name: &str,
    replace: bool,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let suffix = getrandom::u64().map_err(io::Error::other)?;
    let temporary = format!(".semctx-init-{suffix:016x}.tmp");
    let descriptor = openat(
        directory,
        temporary.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(0o644),
    )?;
    let result: io::Result<()> = (|| {
        let mut file = File::from(descriptor);
        write(&mut file)?;
        drop(file);
        if replace {
            renameat(directory, temporary.as_str(), directory, name)?;
        } else {
            linkat(
                directory,
                temporary.as_str(),
                directory,
                name,
                AtFlags::empty(),
            )?;
        }
        Ok(())
    })();
    if replace && result.is_ok() {
        return result;
    }
    let cleanup = unlinkat(directory, temporary.as_str(), AtFlags::empty());
    result.and_then(|()| cleanup.map_err(io::Error::from))
}
