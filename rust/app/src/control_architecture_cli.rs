use std::ffi::OsString;
#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, openat, statat};
#[cfg(unix)]
use rustix::io::Errno;
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

use crate::{
    cli_readiness_refusal::supported_json_error,
    control_explain_cli::{control_error, refuse},
    mcp_dispatch::control_architecture,
    readiness,
};

#[cfg(windows)]
use crate::anchored_local_read::windows::HeldTarget;
#[cfg(unix)]
use crate::anchored_local_read::{open_nofollow_directory_chain, same_node, same_snapshot};

const TARGET_LIMIT: u64 = 1024 * 1024;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["control", "compare-architecture"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "target" | "json"))
    {
        return None;
    }
    let Some(target) = args.flag_string("target") else {
        return Some(refuse("--target is required", None));
    };
    let target = Path::new(target);
    if target.extension()?.to_str()? != "json"
        || !target
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !args.flags().iter().any(|(name, _)| *name == "root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    #[cfg(windows)]
    let cwd = (root == Path::new(".")).then_some(root);
    #[cfg(windows)]
    if cwd.is_none() && !root.is_absolute() {
        return None;
    }
    let root = std::path::absolute(root).ok()?;
    let path = root.join(target.components().collect::<std::path::PathBuf>());
    #[cfg(unix)]
    let captured = CapturedTarget::read(&path)?;
    #[cfg(unix)]
    let source = captured.contents.as_ref().map(|file| file.source.as_str());
    #[cfg(unix)]
    let still_matches = || captured.still_matches(&path);
    #[cfg(windows)]
    let directories = target
        .parent()?
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_str()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    #[cfg(windows)]
    let name = target.file_name()?.to_str()?;
    #[cfg(windows)]
    let captured = HeldTarget::open(&root, &directories, name, cwd, TARGET_LIMIT).ok()?;
    #[cfg(windows)]
    let source = captured.bytes().map(std::str::from_utf8).transpose().ok()?;
    #[cfg(windows)]
    let still_matches = || captured.revalidate(&root, &directories, name).ok();
    let display = path.to_str()?;
    let Some(source) = source else {
        still_matches()?;
        return Some(control_error(
            "IO_ERROR",
            "target architecture file does not exist",
            Some(&json!({"path":display})),
            1,
        ));
    };
    let target = match serde_json::from_str::<Value>(source) {
        Ok(value) => value,
        Err(_) => {
            if !matches!(source.trim_matches([' ', '\t', '\r', '\n']), "" | "{") {
                return None;
            }
            let cause = supported_json_error(source)?;
            still_matches()?;
            return Some(refuse(
                "target architecture file is not valid JSON",
                Some(&json!({"path":display,"cause":cause})),
            ));
        }
    };
    let report = control_architecture::report(&root, &json!({"target":target}))?;
    still_matches()?;
    if args.flag_bool("json") {
        println!("{}", canonical_json(&report).ok()?);
    } else {
        println!(
            "{}: architecture comparison",
            report["terminalStatus"].as_str()?
        );
    }
    Some(0)
}

#[cfg(unix)]
struct CapturedTarget {
    directories: Vec<OwnedFd>,
    contents: Option<OrdinaryFile>,
}

#[cfg(unix)]
struct OrdinaryFile {
    source: String,
    snapshot: Stat,
    handle: File,
}

#[cfg(unix)]
impl CapturedTarget {
    fn read(path: &Path) -> Option<Self> {
        let directories = open_nofollow_directory_chain(path.parent()?).ok()?;
        let parent = directories.last()?;
        let name = path.file_name()?;
        let metadata = match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat)
                if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                    && stat.st_nlink == 1 =>
            {
                stat
            }
            Err(Errno::NOENT) => {
                return Some(Self {
                    directories,
                    contents: None,
                });
            }
            _ => return None,
        };
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = openat(parent, name, flags, Mode::empty()).ok()?;
        let opened = fstat(&file).ok()?;
        if !same_snapshot(&metadata, &opened) || opened.st_nlink != 1 {
            return None;
        }
        let file = File::from(file);
        let mut source = String::new();
        (&file)
            .take(TARGET_LIMIT + 1)
            .read_to_string(&mut source)
            .ok()?;
        let after = fstat(&file).ok()?;
        if source.len() as u64 > TARGET_LIMIT
            || !same_snapshot(&opened, &after)
            || after.st_nlink != 1
        {
            return None;
        }
        Some(Self {
            directories,
            contents: Some(OrdinaryFile {
                source,
                snapshot: after,
                handle: file,
            }),
        })
    }

    fn still_matches(&self, path: &Path) -> Option<()> {
        let current = Self::read(path)?;
        if self.directories.len() != current.directories.len() {
            return None;
        }
        for (before, after) in self.directories.iter().zip(&current.directories) {
            if !same_node(&fstat(before).ok()?, &fstat(after).ok()?) {
                return None;
            }
        }
        match (&self.contents, &current.contents) {
            (None, None) => Some(()),
            (Some(before), Some(after))
                if before.source == after.source
                    && same_snapshot(&before.snapshot, &after.snapshot)
                    && same_snapshot(&before.snapshot, &fstat(&before.handle).ok()?) =>
            {
                Some(())
            }
            _ => None,
        }
    }
}
