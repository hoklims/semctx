use crate::{
    Result,
    worktree_ops::{
        TARGET_DIR_NAME, git_output, is_hex16, lstat_times_ns, now_ns, parse_worktree_list,
        resolve_root, try_flock,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
};

#[derive(Default)]
struct PruneStats {
    removed_entries: usize,
    reclaimed_bytes: u64,
}

struct PruneArgs {
    root: Option<PathBuf>,
    keep_newest: bool,
    cap_gb: f64,
    max_age_days: Option<f64>,
    all_worktrees: bool,
    dry_run: bool,
}

struct FingerprintEntry {
    pkg: String,
    dir_hash: String,
    stems: Vec<String>,
    dep_u64s: Vec<u64>,
    build_hashes: BTreeSet<String>,
    newest_mtime: i128,
}

fn parse_args(args: &[String]) -> Result<PruneArgs> {
    let mut parsed = PruneArgs {
        root: None,
        keep_newest: false,
        cap_gb: 4.0,
        max_age_days: None,
        all_worktrees: false,
        dry_run: false,
    };
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--keep-newest" => parsed.keep_newest = true,
            "--all-worktrees" => parsed.all_worktrees = true,
            "--dry-run" => parsed.dry_run = true,
            "--root" | "--cap-gb" | "--max-age-days" => {
                let value = args.get(index + 1).ok_or("missing option value")?;
                match args[index].as_str() {
                    "--root" => parsed.root = Some(PathBuf::from(value)),
                    "--cap-gb" => {
                        parsed.cap_gb = value.parse().map_err(|_| "invalid --cap-gb value")?;
                    }
                    _ => {
                        parsed.max_age_days =
                            Some(value.parse().map_err(|_| "invalid --max-age-days value")?);
                    }
                }
                index += 1;
            }
            other => return Err(format!("unknown prune-target option: {other}")),
        }
        index += 1;
    }
    Ok(parsed)
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut val = bytes as f64;
    for unit in UNITS {
        if val < 1024.0 || unit == "TiB" {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{val:.1} {unit}")
            };
        }
        val /= 1024.0;
    }
    format!("{bytes} B")
}

fn path_size_and_mtime(path: &Path) -> (u64, i128) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    let mtime = lstat_times_ns(path).map_or(0, |(_, m, _)| m);
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return (meta.len(), mtime);
    }
    let mut total = 0u64;
    let mut newest = mtime;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(m) = fs::symlink_metadata(&p) else {
                continue;
            };
            if let Some((_, em, _)) = lstat_times_ns(&p) {
                newest = newest.max(em);
            }
            if m.is_dir() && !m.file_type().is_symlink() {
                stack.push(p);
            } else {
                total = total.saturating_add(m.len());
            }
        }
    }
    (total, newest)
}

fn remove_entry(path: &Path, dry_run: bool, stats: &mut PruneStats) {
    let (size, _) = path_size_and_mtime(path);
    stats.removed_entries += 1;
    stats.reclaimed_bytes = stats.reclaimed_bytes.saturating_add(size);
    if dry_run {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        let _ = fs::remove_dir_all(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

fn split_hash_dir(name: &str) -> Option<(&str, &str)> {
    let (prefix, hash) = name.rsplit_once('-')?;
    (!prefix.is_empty() && is_hex16(hash)).then_some((prefix, hash))
}

fn extract_deps_hash(file_name: &str) -> Option<&str> {
    let stem = file_name.split('.').next().unwrap_or(file_name);
    let (_, hash) = stem.rsplit_once('-')?;
    is_hex16(hash).then_some(hash)
}

fn decode_le_u64_hex(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if !is_hex16(trimmed) {
        return None;
    }
    let mut bytes = [0u8; 8];
    for (slot, chunk) in bytes.iter_mut().zip(trimmed.as_bytes().chunks_exact(2)) {
        let hex_pair = std::str::from_utf8(chunk).ok()?;
        *slot = u8::from_str_radix(hex_pair, 16).ok()?;
    }
    Some(u64::from_le_bytes(bytes))
}

fn discover_local_crates(repo_root: &Path) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut stack = vec![
        repo_root.join("rust"),
        repo_root.join("tools"),
        repo_root.join("examples"),
    ];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if p.is_dir() {
                if !name_str.starts_with("target") && name_str != "node_modules" {
                    stack.push(p);
                }
            } else if name_str == "Cargo.toml"
                && let Ok(text) = fs::read_to_string(&p)
            {
                record_package_name(&text, &mut names);
            }
        }
    }
    names
}

fn record_package_name(manifest: &str, names: &mut BTreeSet<String>) {
    let mut in_package = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package
            && let Some(rest) = trimmed.strip_prefix("name")
            && let Some(rhs) = rest.trim_start().strip_prefix('=')
        {
            let value = rhs.trim().trim_matches('"');
            if !value.is_empty() {
                names.insert(value.to_owned());
                names.insert(value.replace('-', "_"));
                names.insert(value.replace('_', "-"));
                break;
            }
        }
    }
}

fn collect_build_hashes(value: &serde_json::Value, hashes: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::String(text) => {
            let mut rest = text.as_str();
            while let Some(idx) = rest.find("build/") {
                let after = &rest[idx + 6..];
                let segment = after.split('/').next().unwrap_or("");
                if let Some((_, hash)) = split_hash_dir(segment) {
                    hashes.insert(hash.to_owned());
                }
                rest = after;
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_build_hashes(item, hashes);
            }
        }
        serde_json::Value::Object(map) => {
            for val in map.values() {
                collect_build_hashes(val, hashes);
            }
        }
        _ => {}
    }
}

fn parse_fp_json(fpath: &Path, dep_u64s: &mut Vec<u64>, build_hashes: &mut BTreeSet<String>) {
    let Ok(text) = fs::read_to_string(fpath) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    if let Some(deps) = val.get("deps").and_then(|d| d.as_array()) {
        for dep in deps {
            if let Some(h) = dep.get(3).and_then(|v| v.as_u64()) {
                dep_u64s.push(h);
            }
        }
    }
    if let Some(local) = val.get("local") {
        collect_build_hashes(local, build_hashes);
    }
}

fn index_fingerprints(
    fp_dir: &Path,
) -> (
    BTreeMap<String, FingerprintEntry>,
    BTreeMap<u64, BTreeSet<String>>,
) {
    let mut entries = BTreeMap::new();
    let mut by_fp_u64: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();

    let Ok(read_dir) = fs::read_dir(fp_dir) else {
        return (entries, by_fp_u64);
    };
    for child in read_dir.flatten() {
        let path = child.path();
        let name = child.file_name().to_string_lossy().into_owned();
        if !path.is_dir() {
            continue;
        }
        let Some((pkg, dir_hash)) = split_hash_dir(&name) else {
            continue;
        };
        let (pkg, dir_hash) = (pkg.to_owned(), dir_hash.to_owned());
        let Ok(files) = fs::read_dir(&path) else {
            continue;
        };
        let mut stems = Vec::new();
        let mut dep_u64s = Vec::new();
        let mut build_hashes = BTreeSet::new();
        let mut newest_mtime = 0i128;

        for file in files.flatten() {
            let fpath = file.path();
            if let Some((_, m, _)) = lstat_times_ns(&fpath) {
                newest_mtime = newest_mtime.max(m);
            }
            if fpath.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = fpath.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            stems.push(stem.to_owned());
            if let Ok(raw_hash) = fs::read_to_string(path.join(stem))
                && let Some(u64_val) = decode_le_u64_hex(&raw_hash)
            {
                by_fp_u64.entry(u64_val).or_default().insert(name.clone());
            }
            parse_fp_json(&fpath, &mut dep_u64s, &mut build_hashes);
        }
        entries.insert(
            name,
            FingerprintEntry {
                pkg,
                dir_hash,
                stems,
                dep_u64s,
                build_hashes,
                newest_mtime,
            },
        );
    }
    (entries, by_fp_u64)
}

fn enqueue_deps(
    dep_u64s: &[u64],
    by_fp_u64: &BTreeMap<u64, BTreeSet<String>>,
    keep_dirs: &mut BTreeSet<String>,
    queue: &mut VecDeque<String>,
) {
    for dep_u64 in dep_u64s {
        let Some(dep_dirs) = by_fp_u64.get(dep_u64) else {
            continue;
        };
        for dep_dir in dep_dirs {
            if keep_dirs.insert(dep_dir.clone()) {
                queue.push_back(dep_dir.clone());
            }
        }
    }
}

fn prune_keep_newest(
    profile_dir: &Path,
    local_crates: &BTreeSet<String>,
    dry_run: bool,
    stats: &mut PruneStats,
) {
    let fp_dir = profile_dir.join(".fingerprint");
    if !fp_dir.is_dir() {
        return;
    }
    let (entries, by_fp_u64) = index_fingerprints(&fp_dir);
    if entries.is_empty() {
        return;
    }
    let mut newest_per_target: BTreeMap<(String, String), (i128, String)> = BTreeMap::new();
    for (dir_name, entry) in &entries {
        if !local_crates.contains(&entry.pkg)
            && !local_crates.contains(&entry.pkg.replace('-', "_"))
        {
            continue;
        }
        for stem in &entry.stems {
            let key = (entry.pkg.clone(), stem.clone());
            let replace = newest_per_target
                .get(&key)
                .is_none_or(|(prev, _)| entry.newest_mtime > *prev);
            if replace {
                newest_per_target.insert(key, (entry.newest_mtime, dir_name.clone()));
            }
        }
    }
    if newest_per_target.is_empty() {
        eprintln!(
            "[semctx:prune] skip --keep-newest in {}: no local crate fingerprints found",
            profile_dir.display()
        );
        return;
    }
    let mut keep_dirs = BTreeSet::new();
    let mut keep_hashes = BTreeSet::new();
    let mut queue = VecDeque::new();
    for (_, dir_name) in newest_per_target.values() {
        if keep_dirs.insert(dir_name.clone()) {
            queue.push_back(dir_name.clone());
        }
    }
    while let Some(current) = queue.pop_front() {
        let Some(entry) = entries.get(&current) else {
            continue;
        };
        keep_hashes.insert(entry.dir_hash.clone());
        keep_hashes.extend(entry.build_hashes.iter().cloned());
        enqueue_deps(&entry.dep_u64s, &by_fp_u64, &mut keep_dirs, &mut queue);
    }
    sweep_stale_dirs(profile_dir, &keep_dirs, &keep_hashes, dry_run, stats);
}

fn sweep_stale_dirs(
    profile_dir: &Path,
    keep_dirs: &BTreeSet<String>,
    keep_hashes: &BTreeSet<String>,
    dry_run: bool,
    stats: &mut PruneStats,
) {
    if let Ok(read_dir) = fs::read_dir(profile_dir.join(".fingerprint")) {
        for child in read_dir.flatten() {
            let name = child.file_name().to_string_lossy().into_owned();
            if child.path().is_dir()
                && split_hash_dir(&name).is_some()
                && !keep_dirs.contains(&name)
            {
                remove_entry(&child.path(), dry_run, stats);
            }
        }
    }
    if let Ok(read_dir) = fs::read_dir(profile_dir.join("deps")) {
        for child in read_dir.flatten() {
            let name = child.file_name().to_string_lossy().into_owned();
            if extract_deps_hash(&name).is_some_and(|h| !keep_hashes.contains(h)) {
                remove_entry(&child.path(), dry_run, stats);
            }
        }
    }
    if let Ok(read_dir) = fs::read_dir(profile_dir.join("build")) {
        for child in read_dir.flatten() {
            let name = child.file_name().to_string_lossy().into_owned();
            if split_hash_dir(&name).is_some_and(|(_, h)| !keep_hashes.contains(h)) {
                remove_entry(&child.path(), dry_run, stats);
            }
        }
    }
}

fn prune_incremental_cap(profile_dir: &Path, cap_gb: f64, dry_run: bool, stats: &mut PruneStats) {
    if cap_gb <= 0.0 {
        return;
    }
    let inc_dir = profile_dir.join("incremental");
    let Ok(read_dir) = fs::read_dir(&inc_dir) else {
        return;
    };
    let cap_bytes = (cap_gb * (1024.0 * 1024.0 * 1024.0)) as u64;
    let mut items = Vec::new();
    let mut total = 0u64;
    for child in read_dir.flatten() {
        let path = child.path();
        let (size, mtime) = path_size_and_mtime(&path);
        total = total.saturating_add(size);
        items.push((mtime, size, path));
    }
    if total <= cap_bytes {
        return;
    }
    items.sort_by_key(|(mtime, _, _)| *mtime);
    for (_, size, path) in items {
        if total <= cap_bytes {
            break;
        }
        remove_entry(&path, dry_run, stats);
        total = total.saturating_sub(size);
    }
}

fn prune_by_age(profile_dir: &Path, max_age_days: f64, dry_run: bool, stats: &mut PruneStats) {
    let cutoff = now_ns() - (max_age_days * 86_400.0 * 1_000_000_000.0) as i128;
    for sub in [".fingerprint", "deps", "build", "incremental"] {
        let Ok(read_dir) = fs::read_dir(profile_dir.join(sub)) else {
            continue;
        };
        for child in read_dir.flatten() {
            let (_, mtime) = path_size_and_mtime(&child.path());
            if mtime > 0 && mtime < cutoff {
                remove_entry(&child.path(), dry_run, stats);
            }
        }
    }
}

fn prune_profile(profile_dir: &Path, local_crates: &BTreeSet<String>, args: &PruneArgs) -> String {
    let lock_path = profile_dir.join(".cargo-lock");
    let _lock_guard = if lock_path.exists() {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .or_else(|_| fs::File::open(&lock_path));
        let Ok(file) = file else {
            return "skipped (cannot open .cargo-lock)".into();
        };
        match try_flock(&file, true) {
            Ok(true) => Some(file),
            Ok(false) => return "skipped (active build or test lock)".into(),
            Err(err) => return format!("skipped ({err})"),
        }
    } else {
        None
    };

    let mut stats = PruneStats::default();
    if args.keep_newest {
        prune_keep_newest(profile_dir, local_crates, args.dry_run, &mut stats);
    }
    if let Some(days) = args.max_age_days {
        prune_by_age(profile_dir, days, args.dry_run, &mut stats);
    }
    prune_incremental_cap(profile_dir, args.cap_gb, args.dry_run, &mut stats);
    let verb = if args.dry_run {
        "would remove"
    } else {
        "removed"
    };
    format!(
        "{verb} {} entries ({})",
        stats.removed_entries,
        format_bytes(stats.reclaimed_bytes)
    )
}

fn discover_profiles(target_dir: &Path) -> Vec<PathBuf> {
    let mut profiles = Vec::new();
    let Ok(read_dir) = fs::read_dir(target_dir) else {
        return profiles;
    };
    for child in read_dir.flatten() {
        let p = child.path();
        if p.is_dir() && (p.join(".fingerprint").is_dir() || p.join("incremental").is_dir()) {
            profiles.push(p);
        }
    }
    profiles.sort();
    profiles
}

pub fn run(raw_args: &[String]) -> Result<u8> {
    let args = parse_args(raw_args)?;
    let root = resolve_root(args.root.clone());
    let roots = if args.all_worktrees {
        git_output(&root, &["worktree", "list", "--porcelain"])
            .map(|raw| {
                parse_worktree_list(&raw)
                    .into_iter()
                    .filter(|wt| !wt.bare)
                    .map(|wt| wt.path)
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec![root])
    } else {
        vec![root]
    };

    for wt_root in roots {
        let profiles = discover_profiles(&wt_root.join(TARGET_DIR_NAME));
        if profiles.is_empty() {
            println!(
                "[semctx:prune] {}: no profiles under {TARGET_DIR_NAME}",
                wt_root.display()
            );
            continue;
        }
        let local_crates = discover_local_crates(&wt_root);
        for profile in profiles {
            let name = profile
                .file_name()
                .map_or_else(|| "unknown".into(), |n| n.to_string_lossy().into_owned());
            let summary = prune_profile(&profile, &local_crates, &args);
            println!("[semctx:prune] {} ({name}): {summary}", wt_root.display());
        }
    }
    Ok(0)
}
