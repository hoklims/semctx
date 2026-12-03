use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, Prefix};

use semctx_cli_args::{FlagValue, parse_args};
use semctx_index_write::FirstIndexWorkspace;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    if !parsed
        .flags()
        .iter()
        .any(|(name, _)| *name == "rust-index-preview")
    {
        return None;
    }
    let record = parsed.positionals() == ["index"] && parsed.flag_bool("record");
    let valid_flags = parsed.flags().iter().all(|(name, value)| match *name {
        "json" | "rust-index-preview" => *value == FlagValue::Present,
        "record" => record && *value == FlagValue::Present,
        "root" => value
            .as_str()
            .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
        _ => false,
    });
    if (parsed.positionals() != ["status"] && !record)
        || !parsed.duplicate_flags().is_empty()
        || !parsed.flag_bool("json")
        || !valid_flags
    {
        if record {
            eprintln!(
                "semctx: expected index --json --rust-index-preview --record [--root <path>]"
            );
        } else {
            eprintln!("semctx: expected status --json --rust-index-preview [--root <path>]");
        }
        return Some(2);
    }
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let Some(version) = crate::index_read::tool_version() else {
        let command = if record { "index" } else { "status" };
        eprintln!("semctx: Rust {command} preview: missing app services version");
        return Some(1);
    };
    if record {
        return Some(
            match semctx_rust_markdown_observe::index_first_record(root, &version) {
                Ok(payload) => {
                    println!("{payload:#}");
                    if payload["verification"]["report"]["verdict"] == "BLOCK" {
                        3
                    } else {
                        0
                    }
                }
                Err(error) => {
                    eprintln!("semctx: Rust index preview: {error}");
                    1
                }
            },
        );
    }
    Some(match anchored_status(root, &version) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("semctx: Rust status preview: {error}");
            1
        }
    })
}

fn anchored_status(root: &Path, version: &str) -> io::Result<i32> {
    if root != Path::new(".")
        && (!root.is_absolute()
            || !matches!(root.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))))
    {
        return Err(io::Error::other("status requires an ordinary local path"));
    }
    let workspace = FirstIndexWorkspace::from_root(root)?;
    let _database = open_database(workspace.root_path())?;
    Ok(super::status(workspace.root_path(), version, true))
}

fn open_database(root: &Path) -> io::Result<File> {
    let database = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root.join(".semctx/semctx.db"))?;
    let metadata = database.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(
            "expected an ordinary retained SQLite index",
        ));
    }
    Ok(database)
}
