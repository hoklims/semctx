pub mod prune;
pub mod seed;

use std::{
    fs::File,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

pub const TARGET_DIR_NAME: &str = "target.noindex";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub head: Option<String>,
    pub bare: bool,
}

pub fn git_output(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

pub fn resolve_root(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(path) = explicit {
        return path.canonicalize().unwrap_or(path);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if let Some(bytes) = git_output(&cwd, &["rev-parse", "--show-toplevel"])
        && let Ok(text) = String::from_utf8(bytes)
    {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let root = PathBuf::from(trimmed);
            return root.canonicalize().unwrap_or(root);
        }
    }
    cwd.canonicalize().unwrap_or(cwd)
}

pub fn parse_worktree_list(raw: &[u8]) -> Vec<WorktreeInfo> {
    let text = String::from_utf8_lossy(raw);
    let mut result = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut head: Option<String> = None;
    let mut bare = false;

    for line in text.lines() {
        if line.is_empty() {
            if let Some(p) = path.take() {
                result.push(WorktreeInfo {
                    path: p,
                    head: head.take(),
                    bare,
                });
            }
            bare = false;
            continue;
        }
        if let Some(rest) = line.strip_prefix("worktree ") {
            if let Some(p) = path.take() {
                result.push(WorktreeInfo {
                    path: p,
                    head: head.take(),
                    bare,
                });
            }
            path = Some(PathBuf::from(rest));
            bare = false;
        } else if let Some(rest) = line.strip_prefix("HEAD ") {
            head = Some(rest.trim().to_owned());
        } else if line == "bare" {
            bare = true;
        }
    }
    if let Some(p) = path {
        result.push(WorktreeInfo {
            path: p,
            head,
            bare,
        });
    }
    result
}

pub fn system_time_to_ns(time: SystemTime) -> i128 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(dur) => i128::from(dur.as_secs()) * 1_000_000_000 + i128::from(dur.subsec_nanos()),
        Err(_) => 0,
    }
}

pub fn now_ns() -> i128 {
    system_time_to_ns(SystemTime::now())
}

#[cfg(unix)]
pub fn try_flock(file: &File, exclusive: bool) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    let flags = if exclusive {
        libc::LOCK_EX | libc::LOCK_NB
    } else {
        libc::LOCK_SH | libc::LOCK_NB
    };
    // SAFETY: `file.as_raw_fd()` is a valid open descriptor owned by `file` for this call.
    let rc = unsafe { libc::flock(file.as_raw_fd(), flags) };
    if rc == 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    if err.kind() == std::io::ErrorKind::WouldBlock {
        return Ok(false);
    }
    Err(err)
}

#[cfg(not(unix))]
pub fn try_flock(_file: &File, _exclusive: bool) -> std::io::Result<bool> {
    Ok(true)
}

#[cfg(unix)]
pub fn set_times_nofollow(path: &Path, atime_ns: i128, mtime_ns: i128) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    let to_spec = |ns: i128| libc::timespec {
        tv_sec: (ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (ns % 1_000_000_000) as libc::c_long,
    };
    let times = [to_spec(atime_ns), to_spec(mtime_ns)];
    // SAFETY: `c_path` is a valid NUL-terminated path and `times` points to a 2-element array.
    let _ = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_path.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
}

#[cfg(not(unix))]
pub fn set_times_nofollow(_path: &Path, _atime_ns: i128, _mtime_ns: i128) {}

#[cfg(unix)]
pub fn lstat_times_ns(path: &Path) -> Option<(i128, i128, bool)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path).ok()?;
    let atime = i128::from(meta.atime()) * 1_000_000_000 + i128::from(meta.atime_nsec());
    let mtime = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
    Some((atime, mtime, meta.is_dir()))
}

#[cfg(not(unix))]
pub fn lstat_times_ns(path: &Path) -> Option<(i128, i128, bool)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mtime = meta.modified().map(system_time_to_ns).unwrap_or(0);
    let atime = meta.accessed().map(system_time_to_ns).unwrap_or(mtime);
    Some((atime, mtime, meta.is_dir()))
}

pub fn is_hex16(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
