//! Offline replay has no repository preflight. The request names the only file to read.
use crate::{mcp_dispatch, readiness};
use semctx_cli_args::ParsedArgs;
use std::io::{self, Write};
use std::path::Path;

const INPUT_ERROR: &str = "expected a local regular verification request file of at most 1 MiB";
const MISSING: &str = "change authorization verification request file does not exist";

#[cfg(unix)]
fn read(parent: &Path, name: &str) -> Result<Vec<u8>, &'static str> {
    use crate::anchored_local_read::{RetainedInput, open_nofollow_directory_chain};
    use std::os::fd::AsFd;

    let open = || {
        let directories = open_nofollow_directory_chain(parent)?;
        let directory = directories
            .last()
            .ok_or_else(|| io::Error::other(INPUT_ERROR))?;
        RetainedInput::open(directory.as_fd(), name.as_ref())
    };
    let input = open().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            MISSING
        } else {
            INPUT_ERROR
        }
    })?;
    if !open()
        .and_then(|current| input.matches(current))
        .unwrap_or(false)
    {
        return Err(INPUT_ERROR);
    }
    Ok(input.bytes)
}

#[cfg(windows)]
fn read(parent: &Path, name: &str) -> Result<Vec<u8>, &'static str> {
    use crate::anchored_local_read::windows::read_bounded;
    read_bounded(parent, &[], name, 1024 * 1024)
        .map_err(|_| INPUT_ERROR)?
        .ok_or(MISSING)
}

fn request(args: &ParsedArgs<'_>, file: &str) -> Result<Vec<u8>, &'static str> {
    if !args.duplicate_flags().is_empty()
        || args
            .flag_string("json")
            .is_some_and(|flag| !matches!(flag, "true" | "false"))
    {
        return Err("invalid or duplicate option for semctx control verify-authorization");
    }
    let root = match args.flag_string("root") {
        Some(dir) if !dir.is_empty() && !dir.starts_with('-') => Path::new(dir),
        None if !args.flags().iter().any(|(name, _)| *name == "root") => Path::new("."),
        _ => return Err("invalid --root for semctx control verify-authorization"),
    };
    let path = Path::new(file);
    if !readiness::ordinary_path(root) || !readiness::ordinary_path(path) {
        return Err(INPUT_ERROR);
    }
    let absolute = std::path::absolute(root.join(path)).map_err(|_| INPUT_ERROR)?;
    let parent = absolute.parent().ok_or(INPUT_ERROR)?;
    let name = absolute
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(INPUT_ERROR)?;
    read(parent, name)
}

pub(super) fn run(args: &ParsedArgs<'_>, file: &str) -> Result<i32, &'static str> {
    let bytes = request(args, file)?;
    let (text, passed) = mcp_dispatch::verify_offline(&bytes)?;
    writeln!(io::stdout().lock(), "{text}").map_err(|_| "cannot write the verification report")?;
    Ok(if passed { 0 } else { 3 })
}
