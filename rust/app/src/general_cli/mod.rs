mod change;
mod control_ops;
mod init_install;
mod semantic_impact;

use semctx_cli_args::{ParsedArgs, parse_args};
use semctx_index_publication::canonical_repository_path;
use serde_json::Value;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(crate) fn run(raw_args: &[OsString]) -> Option<i32> {
    let tokens = raw_args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&tokens);
    if !args.duplicate_flags().is_empty()
        || args.flag_string("json").is_some()
        || args.flag_string("dry-run").is_some()
        || args.flag_string("staged").is_some()
    {
        return None;
    }
    let raw_root = match args.flag_string("root") {
        Some("") => return None,
        Some(path) if path.starts_with('-') => return None,
        Some(path) => PathBuf::from(path),
        None => std::env::current_dir().ok()?,
    };
    if has_linked_or_reparse_ancestor(&raw_root) || is_linked_or_reparse(&raw_root.join(".semctx"))
    {
        return None;
    }
    let command = *args.positionals().first()?;
    match command {
        "change" => change::run(&args),
        "semantic" => semantic_impact::run_semantic(&args),
        "impact" => semantic_impact::run_impact(&args),
        "init" => init_install::run_init(&args),
        "setup" => init_install::run_setup(&args),
        "install" => init_install::run_install(&args),
        "control" => control_ops::run_control(&args),
        "inspect" => control_ops::run_inspect(&args),
        "migrate" => control_ops::run_migrate(&args),
        _ => None,
    }
}

fn has_linked_or_reparse_ancestor(path: &Path) -> bool {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    for ancestor in absolute.ancestors() {
        if ancestor.as_os_str().is_empty() || ancestor.parent().is_none() {
            continue;
        }
        if is_linked_or_reparse(ancestor) {
            return true;
        }
    }
    false
}

fn is_linked_or_reparse(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

pub(super) fn resolve_root(args: &ParsedArgs<'_>) -> Result<PathBuf, String> {
    let raw = match args.flag_string("root") {
        Some("") => return Err("--root cannot be empty".to_owned()),
        Some(path) if path.starts_with('-') => return Err("invalid --root value".to_owned()),
        Some(path) => PathBuf::from(path),
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    canonical_repository_path(&raw).map_err(|e| e.to_string())
}

pub(super) fn csv_list(args: &ParsedArgs<'_>, flag: &str) -> Vec<String> {
    args.flag_string(flag)
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn emit_error(code: &str, message: impl AsRef<str>) -> i32 {
    eprintln!("ERROR [{code}] {}", message.as_ref());
    1
}

pub(super) fn print_json(value: &Value) -> i32 {
    match serde_json::to_string_pretty(value) {
        Ok(rendered) => {
            println!("{rendered}");
            0
        }
        Err(error) => emit_error("INTERNAL_ERROR", error.to_string()),
    }
}

pub(super) fn write_atomic_regular(target: &Path, contents: &[u8]) -> io::Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::other("target path has no parent"))?;
    fs::create_dir_all(parent)?;
    if let Ok(meta) = fs::symlink_metadata(target)
        && (meta.is_symlink() || !meta.is_file())
    {
        return Err(io::Error::other("refusing to overwrite non-regular file"));
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".semctx-write-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    temp.persist(target).map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn ensure_real_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() || !meta.is_dir() => Err(io::Error::other(format!(
            "invalid directory: {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir_all(path),
        Err(error) => Err(error),
    }
}

pub(super) fn normalize_change_id(raw: &str) -> String {
    if raw.starts_with("change.") {
        raw.to_owned()
    } else {
        format!("change.{raw}")
    }
}

pub(super) fn now_iso() -> String {
    const FMT: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    );
    time::OffsetDateTime::now_utc()
        .format(FMT)
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned())
}
