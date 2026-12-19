use std::ffi::OsString;
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

#[cfg(unix)]
use rustix::fs::{Mode, OFlags, fstat, open};
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::Value;

#[cfg(unix)]
use crate::anchored_local_read::{open_nofollow_directory_chain, same_node};

#[cfg(windows)]
mod windows;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let args = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&args);
    let ["control", "handoff", rest @ ..] = args.positionals() else {
        return None;
    };
    if rest.first() == Some(&"explain")
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let [input] = rest else {
        return Some(error("usage: semctx control handoff <input.json>"));
    };
    if input.is_empty() {
        return Some(error("usage: semctx control handoff <input.json>"));
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !args.flags().iter().any(|(name, _)| *name == "root") => Path::new("."),
        _ => return None,
    };
    #[cfg(unix)]
    let (root, anchor) = anchored_root(root)?;
    #[cfg(unix)]
    let input = root.join(input);
    #[cfg(unix)]
    let bytes = match std::fs::read(&input) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return missing_input(&input);
        }
        Err(_) => return None,
    };
    #[cfg(windows)]
    let invocation = windows::Invocation::read(root, Path::new(input))?;
    #[cfg(windows)]
    let Some(bytes) = invocation.bytes.as_deref() else {
        return missing_input(&invocation.input);
    };
    #[cfg(unix)]
    let request: Value = serde_json::from_slice(&bytes).ok()?;
    #[cfg(windows)]
    let request: Value = serde_json::from_slice(bytes).ok()?;
    if !request.is_object() {
        return Some(error("control handoff input must be a JSON object"));
    }
    #[cfg(unix)]
    let report = crate::semantic_slice::resume_v2::capture(&root, &anchor, &request)?;
    #[cfg(windows)]
    let report = crate::semantic_slice::resume_v2::windows_capture::capture_for_cli(
        &invocation.root,
        &request,
    )?;
    let report = match report {
        Ok(report) => report,
        Err(crate::semantic_slice::resume_v2::CaptureError::AfterPublication) => {
            return Some(error(
                "control handoff record linked but final verification failed",
            ));
        }
    };
    println!("{}", canonical_json(&report).ok()?);
    Some(if report["status"] == "REFUSED" { 3 } else { 0 })
}

#[cfg(unix)]
fn anchored_root(root: &Path) -> Option<(PathBuf, Vec<OwnedFd>)> {
    if root.is_absolute() {
        return Some((root.to_owned(), open_nofollow_directory_chain(root).ok()?));
    }
    let current = open(
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let cwd = std::env::current_dir().ok()?;
    let path = cwd.join(root);
    let anchor = open_nofollow_directory_chain(&path).ok()?;
    let physical = anchor.get(cwd.components().count().checked_sub(1)?)?;
    if !same_node(&fstat(&current).ok()?, &fstat(physical).ok()?) {
        return None;
    }
    Some((path, anchor))
}

fn missing_input(path: &Path) -> Option<i32> {
    Some(error(&format!(
        "control handoff input file does not exist: {}",
        path.to_str()?
    )))
}

fn error(message: &str) -> i32 {
    let marker =
        crate::index_v2_shared::paint("ERROR", 31, crate::index_v2_shared::color_enabled());
    eprintln!("{marker} Error: {message}");
    1
}
