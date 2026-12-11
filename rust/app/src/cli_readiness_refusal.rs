use semctx_cli_args::parse_args;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, IsTerminal, Read};
use std::path::{Component, Path, PathBuf, Prefix};

const CONFIG_LIMIT: u64 = 1024 * 1024;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&tokens);
    let inspect =
        cfg!(feature = "native-only") && matches!(parsed.positionals(), ["inspect", "symbol", _]);
    let verify = match parsed.positionals() {
        ["verify", "diff"] => true,
        ["index"] => false,
        _ if inspect => false,
        _ => return None,
    };
    if !parsed.duplicate_flags().is_empty()
        || parsed.flags().iter().any(|(name, _)| match *name {
            "root" | "json" => false,
            "format" | "strict" | "fail-on" => !verify,
            _ => true,
        })
        || parsed
            .flag_string("format")
            .is_some_and(|format| !matches!(format, "text" | "json" | "github"))
        || !parsed.flag_bool("strict")
            && parsed
                .flag_string("fail-on")
                .is_some_and(|fail_on| !matches!(fail_on, "block" | "warn" | "none"))
    {
        return None;
    }
    let root = match parsed.flag_string("root") {
        Some(path) if !path.is_empty() && !path.starts_with('-') => PathBuf::from(path),
        None if !parsed.flags().iter().any(|(name, _)| *name == "root") => {
            std::env::current_dir().ok()?
        }
        _ => return None,
    };
    if !ordinary_path(&root) {
        return None;
    }
    let normalized_root: PathBuf = root.components().collect();
    let workspace = normalized_root.join(".semctx");
    let observed = match observe_workspace(&workspace)? {
        Ok(observed) => observed,
        Err(refusal) if !inspect => return Some(refusal.write()),
        Err(_) => return None,
    };
    match parsed.positionals() {
        ["verify", "diff"] if !observed.has_database => Some(
            Refusal {
                message: format!(
                    "[REPO_NOT_INDEXED] repository index is absent at {}; run MCP semctx_setup (confirm:true) or 'semctx setup' first",
                    root.display()
                ),
                details: json!({"root": root}),
            }
            .write(),
        ),
        ["inspect", "symbol", _] => inspect_refusal(&normalized_root, &observed),
        ["index"] => {
            let config = workspace.join("config.json");
            let cause = supported_json_error(&read_config(&workspace).ok()?)?;
            Some(
                Refusal {
                    message: "[CONFIG_INVALID] config.json is not valid JSON".to_owned(),
                    details: json!({"path":config,"cause":cause}),
                }
                .write(),
            )
        }
        _ => None,
    }
}

fn inspect_refusal(root: &Path, observed: &Workspace) -> Option<i32> {
    let lexical_root: PathBuf = root
        .components()
        .filter(|component| *component != Component::CurDir)
        .collect();
    let database = lexical_root.join(".semctx").join("semctx.db");
    if !observed.has_database {
        return Some(
            Refusal {
                message: format!(
                    "[STORE_ERROR] repository store does not exist at {}",
                    database.display()
                ),
                details: json!({"dbPath": database}),
            }
            .write(),
        );
    }
    use semctx_index_snapshot::{ReadinessError, check_checkpointed_index_ready};
    if matches!(
        check_checkpointed_index_ready(root),
        Err(ReadinessError::RepoNotIndexed)
    ) && matches!(observe_entry(&database), Some(Some(Entry::File)))
    {
        return Some(
            Refusal {
                message: "[REPO_NOT_INDEXED] repository is not indexed; run 'semctx index' first"
                    .to_owned(),
                details: Value::Null,
            }
            .write(),
        );
    }
    None
}

fn ordinary_path(root: &Path) -> bool {
    !root.components().any(|component| match component {
        Component::ParentDir => true,
        Component::Prefix(prefix) => {
            !root.is_absolute() || !matches!(prefix.kind(), Prefix::Disk(_))
        }
        _ => false,
    })
}

struct Workspace {
    has_database: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Directory,
    File,
    Other,
}

impl Entry {
    fn name(self) -> &'static str {
        match self {
            Self::Directory => "directory",
            Self::File => "file",
            Self::Other => "unsupported",
        }
    }
}

fn observe_entry(path: &Path) -> Option<Option<Entry>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    };
    if !unlinked(&metadata) {
        return None;
    }
    Some(Some(if metadata.is_dir() {
        Entry::Directory
    } else if metadata.is_file() {
        Entry::File
    } else {
        Entry::Other
    }))
}

fn observe_workspace(workspace: &Path) -> Option<Result<Workspace, Refusal>> {
    let mut has_config = false;
    let mut has_database = false;
    for (name, expected) in [
        ("", Entry::Directory),
        ("context-packs", Entry::Directory),
        ("config.json", Entry::File),
        ("semctx.db", Entry::File),
        ("verification-state.json", Entry::File),
    ] {
        let path = if name.is_empty() {
            workspace.to_path_buf()
        } else {
            workspace.join(name)
        };
        let Some(actual) = observe_entry(&path)? else {
            if name.is_empty() {
                return None;
            }
            continue;
        };
        if actual != expected {
            let expected = expected.name();
            return Some(Err(Refusal {
                message: format!("[CONFIG_INVALID] workspace entry must be a {expected}"),
                details: json!({"path":path,"expected":expected}),
            }));
        }
        has_config |= name == "config.json";
        has_database |= name == "semctx.db";
    }
    has_config.then_some(Ok(Workspace { has_database }))
}

fn unlinked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !metadata.file_type().is_symlink()
}

pub(crate) fn read_config(workspace: &Path) -> io::Result<String> {
    let file = open_config(workspace)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || !unlinked(&metadata) {
        return Err(io::Error::other("expected regular configuration file"));
    }
    let mut source = String::new();
    file.take(CONFIG_LIMIT + 1).read_to_string(&mut source)?;
    if source.len() as u64 > CONFIG_LIMIT {
        return Err(io::Error::other("configuration exceeds capture limit"));
    }
    Ok(source)
}

#[cfg(unix)]
fn open_config(workspace: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let directory = open(workspace, flags | OFlags::DIRECTORY, Mode::empty())?;
    Ok(File::from(openat(
        &directory,
        "config.json",
        flags | OFlags::NONBLOCK,
        Mode::empty(),
    )?))
}

#[cfg(windows)]
fn open_config(workspace: &Path) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let dir = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(workspace)?;
    let dir_meta = dir.metadata()?;
    if !dir_meta.is_dir() || (dir_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            ".semctx must be a real directory",
        ));
    }
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(workspace.join("config.json"))
}

fn json_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\r' | '\n')
}

pub(crate) fn supported_json_error(source: &str) -> Option<&'static str> {
    let remaining = source.trim_start_matches(json_whitespace);
    if remaining.is_empty() {
        return Some("SyntaxError: JSON Parse error: Unexpected EOF");
    }
    let first_property = remaining
        .strip_prefix('{')?
        .trim_start_matches(json_whitespace);
    if first_property.is_empty() || first_property.starts_with(|ch: char| ch.is_ascii_alphabetic())
    {
        return Some("SyntaxError: JSON Parse error: Expected '}'");
    }
    None
}

struct Refusal {
    message: String,
    details: Value,
}

impl Refusal {
    fn write(self) -> i32 {
        let color = io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        let label = if color {
            "\x1b[31mERROR\x1b[0m"
        } else {
            "ERROR"
        };
        eprintln!("{label} {}", self.message);
        if !self.details.is_null() {
            if color {
                println!("\x1b[2m{:#}\x1b[0m", self.details);
            } else {
                println!("{:#}", self.details);
            }
        }
        1
    }
}
