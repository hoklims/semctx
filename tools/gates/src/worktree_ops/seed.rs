use crate::worktree_ops::{
    TARGET_DIR_NAME, WorktreeInfo, git_output, is_hex16, lstat_times_ns, now_ns,
    parse_worktree_list, resolve_root, set_times_nofollow, try_flock,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
};

const STAGING_DIR_NAME: &str = "target.noindex.seeding";
const MAIN_PRODUCT_CRATE: &str = "semctx";

struct Candidate {
    worktree: WorktreeInfo,
    diff_count: usize,
    latest_mtime_ns: i128,
}

fn warn(message: &str) {
    eprintln!("[semctx:seed] {message}");
}

fn parse_root_arg(args: &[String]) -> Option<PathBuf> {
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--root"
            && let Some(val) = args.get(index + 1)
        {
            return Some(PathBuf::from(val));
        }
        index += 1;
    }
    None
}

fn is_apfs(path: &Path) -> bool {
    if cfg!(not(target_os = "macos")) {
        return false;
    }
    Command::new("df")
        .args(["-T", "apfs"])
        .arg(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn is_main_product_fp_dir(name: &str) -> bool {
    name.strip_prefix(&format!("{MAIN_PRODUCT_CRATE}-"))
        .is_some_and(is_hex16)
}

fn find_completed_main_product_mtime(fp_dir: &Path) -> Option<i128> {
    let mut latest: Option<i128> = None;
    for entry in fs::read_dir(fp_dir).ok()?.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !is_main_product_fp_dir(name_str) || !entry.path().is_dir() {
            continue;
        }
        let Ok(children) = fs::read_dir(entry.path()) else {
            continue;
        };
        for child in children.flatten() {
            if child
                .file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("dep-"))
                && let Some((_, mtime, _)) = lstat_times_ns(&child.path())
            {
                latest = Some(latest.map_or(mtime, |prev| prev.max(mtime)));
            }
        }
    }
    latest
}

fn compute_diff_count(dst_root: &Path, src_head: Option<&str>, dst_head: Option<&str>) -> usize {
    let (Some(src), Some(dst)) = (src_head, dst_head) else {
        return usize::MAX;
    };
    if src == dst {
        return 0;
    }
    let Some(bytes) = git_output(dst_root, &["diff", "--name-only", src, dst]) else {
        return usize::MAX;
    };
    bytes
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .count()
}

fn clone_cow_target(src_target: &Path, dst_root: &Path) -> Result<(), String> {
    let staging = dst_root.join(STAGING_DIR_NAME);
    let dst_target = dst_root.join(TARGET_DIR_NAME);
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let copy_result = (|| -> Result<(), String> {
        for meta in [".rustc_info.json", "CACHEDIR.TAG"] {
            let src_meta = src_target.join(meta);
            if src_meta.is_file() {
                run_cp(&["-cp"], &src_meta, &staging.join(meta))?;
            }
        }
        run_cp(&["-cpR"], &src_target.join("debug"), &staging.join("debug"))?;
        if !dst_target.exists() {
            fs::rename(&staging, &dst_target).map_err(|e| e.to_string())?;
        } else {
            for meta in [".rustc_info.json", "CACHEDIR.TAG"] {
                let staged_meta = staging.join(meta);
                let target_meta = dst_target.join(meta);
                if staged_meta.exists() && !target_meta.exists() {
                    fs::rename(&staged_meta, &target_meta).map_err(|e| e.to_string())?;
                }
            }
            fs::rename(staging.join("debug"), dst_target.join("debug"))
                .map_err(|e| e.to_string())?;
            let _ = fs::remove_dir_all(&staging);
        }
        Ok(())
    })();

    if copy_result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    copy_result
}

fn run_cp(flags: &[&str], src: &Path, dst: &Path) -> Result<(), String> {
    let out = Command::new("cp")
        .args(flags)
        .arg(src)
        .arg(dst)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    Err(if stderr.is_empty() {
        format!("cp exited with {}", out.status)
    } else {
        stderr
    })
}

type TrackedBlobs = (BTreeMap<String, (String, String)>, BTreeSet<String>);

fn read_tracked_blobs(root: &Path) -> Result<TrackedBlobs, String> {
    let bytes = git_output(root, &["ls-files", "-s", "-z"])
        .ok_or_else(|| format!("git ls-files failed in {}", root.display()))?;
    let mut blobs = BTreeMap::new();
    let mut conflicted = BTreeSet::new();
    for entry in bytes.split(|b| *b == 0) {
        if entry.is_empty() {
            continue;
        }
        let Some(tab) = entry.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let meta = String::from_utf8_lossy(&entry[..tab]);
        let parts: Vec<&str> = meta.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let rel = String::from_utf8_lossy(&entry[tab + 1..]).into_owned();
        if parts[2] != "0" {
            conflicted.insert(rel.clone());
            blobs.remove(&rel);
        } else if !conflicted.contains(&rel) {
            blobs.insert(rel, (parts[0].to_owned(), parts[1].to_owned()));
        }
    }
    Ok((blobs, conflicted))
}

fn read_dirty_paths(root: &Path) -> Result<BTreeSet<String>, String> {
    let bytes = git_output(
        root,
        &["status", "--porcelain", "-z", "--untracked-files=all"],
    )
    .ok_or_else(|| format!("git status failed in {}", root.display()))?;
    let mut dirty = BTreeSet::new();
    let tokens: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        index += 1;
        if token.len() < 4 {
            continue;
        }
        let xy = &token[..2];
        dirty.insert(String::from_utf8_lossy(&token[3..]).into_owned());
        if xy.contains(&b'R') || xy.contains(&b'C') {
            if let Some(old) = tokens.get(index)
                && !old.is_empty()
            {
                dirty.insert(String::from_utf8_lossy(old).into_owned());
            }
            index += 1;
        }
    }
    Ok(dirty)
}

fn insert_ancestors(set: &mut BTreeSet<String>, relpath: &str) {
    let mut current = relpath;
    while let Some(idx) = current.rfind('/') {
        current = &current[..idx];
        set.insert(current.to_owned());
    }
}

fn align_mtimes(
    src_root: &Path,
    dst_root: &Path,
    stamp_ns: i128,
) -> Result<(usize, usize), String> {
    let (src_tracked, src_conflicted) = read_tracked_blobs(src_root)?;
    let (dst_tracked, dst_conflicted) = read_tracked_blobs(dst_root)?;
    let mut src_dirty = read_dirty_paths(src_root)?;
    src_dirty.extend(src_conflicted);
    let mut dst_dirty = read_dirty_paths(dst_root)?;
    dst_dirty.extend(dst_conflicted);

    let mut all_dst: BTreeSet<String> = dst_tracked.keys().cloned().collect();
    all_dst.extend(dst_dirty.iter().cloned());

    let mut candidate_dirs = BTreeSet::new();
    let mut dirty_dirs = BTreeSet::new();
    let mut matched = 0usize;
    let mut touched = 0usize;

    for rel in &all_dst {
        let dst_file = dst_root.join(rel);
        let Some((_, _, is_dir)) = lstat_times_ns(&dst_file) else {
            insert_ancestors(&mut dirty_dirs, rel);
            continue;
        };
        if is_dir {
            dirty_dirs.insert(rel.clone());
            insert_ancestors(&mut dirty_dirs, rel);
            continue;
        }
        let identical = src_tracked
            .get(rel)
            .is_some_and(|v| dst_tracked.get(rel) == Some(v))
            && !src_dirty.contains(rel)
            && !dst_dirty.contains(rel);
        if identical && let Some((atime, mtime, false)) = lstat_times_ns(&src_root.join(rel)) {
            set_times_nofollow(&dst_file, atime, mtime);
            insert_ancestors(&mut candidate_dirs, rel);
            matched += 1;
        } else {
            set_times_nofollow(&dst_file, stamp_ns, stamp_ns);
            insert_ancestors(&mut dirty_dirs, rel);
            touched += 1;
        }
    }

    for missing in src_tracked.keys().chain(src_dirty.iter()) {
        if !all_dst.contains(missing) {
            insert_ancestors(&mut dirty_dirs, missing);
        }
    }

    let mut dirs: Vec<String> = candidate_dirs.union(&dirty_dirs).cloned().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
    for rel_dir in dirs {
        let dst_dir = dst_root.join(&rel_dir);
        if !lstat_times_ns(&dst_dir).is_some_and(|(_, _, is_dir)| is_dir) {
            continue;
        }
        if !dirty_dirs.contains(&rel_dir)
            && let Some((atime, mtime, true)) = lstat_times_ns(&src_root.join(&rel_dir))
        {
            set_times_nofollow(&dst_dir, atime, mtime);
        } else {
            set_times_nofollow(&dst_dir, stamp_ns, stamp_ns);
        }
    }
    Ok((matched, touched))
}

fn try_seed_from(candidate: &Candidate, dst_root: &Path) -> Result<String, String> {
    let src_root = &candidate.worktree.path;
    let src_target = src_root.join(TARGET_DIR_NAME);
    let lock_path = src_target.join("debug").join(".cargo-lock");
    let _lock_guard = if lock_path.exists() {
        let file = File::open(&lock_path).map_err(|e| format!("cannot open .cargo-lock ({e})"))?;
        if !try_flock(&file, false).map_err(|e| format!("cannot flock .cargo-lock ({e})"))? {
            return Err("active build holds .cargo-lock".into());
        }
        Some(file)
    } else {
        None
    };

    clone_cow_target(&src_target, dst_root).map_err(|e| format!("CoW clone failed ({e})"))?;
    drop(_lock_guard);

    let stamp_ns = now_ns().max(candidate.latest_mtime_ns + 1_000_000);
    match align_mtimes(src_root, dst_root, stamp_ns) {
        Ok((matched, touched)) => Ok(format!(
            "seeded from {} (diff={}, aligned={matched}, touched={touched})",
            src_root.display(),
            candidate.diff_count
        )),
        Err(err) => Ok(format!(
            "seeded from {} (mtime alignment warning: {err})",
            src_root.display()
        )),
    }
}

fn select_candidates(
    dst_root: &Path,
    worktrees: Vec<WorktreeInfo>,
    dst_head: Option<&str>,
) -> (Vec<Candidate>, Vec<(String, String)>) {
    let dst_toolchain = fs::read(dst_root.join("rust-toolchain.toml")).ok();
    let mut candidates = Vec::new();
    let mut reasons = Vec::new();

    for wt in worktrees {
        if wt.bare {
            continue;
        }
        let src_resolved = wt.path.canonicalize().unwrap_or_else(|_| wt.path.clone());
        if src_resolved == dst_root {
            continue;
        }
        let label = src_resolved.display().to_string();
        let fp_dir = src_resolved
            .join(TARGET_DIR_NAME)
            .join("debug")
            .join(".fingerprint");
        if !fp_dir.is_dir() {
            reasons.push((
                label,
                format!("missing {TARGET_DIR_NAME}/debug/.fingerprint"),
            ));
            continue;
        }
        if fs::read(src_resolved.join("rust-toolchain.toml")).ok() != dst_toolchain {
            reasons.push((label, "rust-toolchain.toml differs".into()));
            continue;
        }
        let Some(latest_mtime_ns) = find_completed_main_product_mtime(&fp_dir) else {
            reasons.push((
                label,
                format!("no completed {MAIN_PRODUCT_CRATE} fingerprint dep-*"),
            ));
            continue;
        };
        let diff_count = compute_diff_count(dst_root, wt.head.as_deref(), dst_head);
        candidates.push(Candidate {
            worktree: WorktreeInfo {
                path: src_resolved,
                head: wt.head,
                bare: false,
            },
            diff_count,
            latest_mtime_ns,
        });
    }
    candidates.sort_by(|a, b| {
        a.diff_count
            .cmp(&b.diff_count)
            .then_with(|| b.latest_mtime_ns.cmp(&a.latest_mtime_ns))
    });
    (candidates, reasons)
}

pub fn run(args: &[String]) -> u8 {
    if std::env::var_os("CI").is_some_and(|v| !v.is_empty()) {
        return 0;
    }
    if std::env::var("SEMCTX_SEED_TARGET").ok().as_deref() == Some("0") {
        return 0;
    }
    let dst_root = resolve_root(parse_root_arg(args));
    if dst_root.join(TARGET_DIR_NAME).join("debug").exists() {
        return 0;
    }
    if !is_apfs(&dst_root) {
        warn(&format!(
            "skipped: {} is not on macOS APFS",
            dst_root.display()
        ));
        return 0;
    }
    let Some(raw) = git_output(&dst_root, &["worktree", "list", "--porcelain"]) else {
        warn("skipped: git worktree list failed");
        return 0;
    };
    let worktrees = parse_worktree_list(&raw);
    let dst_head = worktrees
        .iter()
        .find(|wt| wt.path.canonicalize().ok().as_deref() == Some(dst_root.as_path()))
        .and_then(|wt| wt.head.clone())
        .or_else(|| {
            git_output(&dst_root, &["rev-parse", "HEAD"])
                .and_then(|b| String::from_utf8(b).ok())
                .map(|s| s.trim().to_owned())
        });

    let (candidates, mut reasons) = select_candidates(&dst_root, worktrees, dst_head.as_deref());
    for candidate in &candidates {
        match try_seed_from(candidate, &dst_root) {
            Ok(detail) => {
                warn(&detail);
                return 0;
            }
            Err(reason) => reasons.push((candidate.worktree.path.display().to_string(), reason)),
        }
    }
    if reasons.is_empty() {
        warn("skipped: no sibling worktrees available");
    } else {
        warn("could not seed target.noindex from any sibling worktree:");
        for (path, reason) in reasons {
            warn(&format!("  - {path}: {reason}"));
        }
    }
    0
}
