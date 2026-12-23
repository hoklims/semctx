#!/usr/bin/env python3
from __future__ import annotations

import argparse
import fcntl
import json
import os
import re
import shutil
import subprocess
import sys
import time
from collections import deque
from dataclasses import dataclass
from pathlib import Path

TARGET_DIR_NAME = "target.noindex"
HASH_DIR_RE = re.compile(r"^(.+)-([0-9a-f]{16})$")
DEPS_HASH_RE = re.compile(r"-([0-9a-f]{16})(?:\.[^/]+)?$")
PACKAGE_NAME_RE = re.compile(r'^\s*name\s*=\s*"([^"]+)"', re.MULTILINE)
BUILD_OUT_RE = re.compile(r"(?:^|/)build/([^/]+-[0-9a-f]{16})(?:/|$)")


@dataclass
class PruneStats:
    removed_entries: int = 0
    reclaimed_bytes: int = 0


def format_bytes(num_bytes: int) -> str:
    units = ["B", "KiB", "MiB", "GiB", "TiB"]
    value = float(num_bytes)
    for unit in units:
        if value < 1024.0 or unit == units[-1]:
            return f"{value:.1f} {unit}" if unit != "B" else f"{int(value)} B"
        value /= 1024.0
    return f"{num_bytes} B"


def path_size_and_mtime(path: Path) -> tuple[int, int]:
    try:
        st = path.lstat()
    except OSError:
        return 0, 0
    if not path.is_dir() or path.is_symlink():
        return st.st_size, st.st_mtime_ns
    total = 0
    newest = st.st_mtime_ns
    for root, dirs, files in os.walk(path, followlinks=False):
        root_path = Path(root)
        for name in dirs:
            try:
                dst = (root_path / name).lstat()
                if dst.st_mtime_ns > newest:
                    newest = dst.st_mtime_ns
            except OSError:
                pass
        for name in files:
            try:
                fst = (root_path / name).lstat()
                total += fst.st_size
                if fst.st_mtime_ns > newest:
                    newest = fst.st_mtime_ns
            except OSError:
                pass
    return total, newest


def remove_entry(path: Path, dry_run: bool, stats: PruneStats) -> None:
    size, _ = path_size_and_mtime(path)
    stats.removed_entries += 1
    stats.reclaimed_bytes += size
    if dry_run:
        return
    try:
        if path.is_dir() and not path.is_symlink():
            shutil.rmtree(path)
        else:
            path.unlink()
    except FileNotFoundError:
        pass


def discover_local_crates(repo_root: Path) -> set[str]:
    names: set[str] = set()
    for base in (repo_root / "rust", repo_root / "tools", repo_root / "examples"):
        if not base.is_dir():
            continue
        for manifest in base.rglob("Cargo.toml"):
            if any(part.startswith("target") or part == "node_modules" for part in manifest.parts):
                continue
            try:
                text = manifest.read_text(encoding="utf-8")
            except OSError:
                continue
            in_package = False
            for line in text.splitlines():
                stripped = line.strip()
                if stripped.startswith("["):
                    in_package = stripped == "[package]"
                    continue
                if in_package:
                    match = PACKAGE_NAME_RE.match(line)
                    if match:
                        pkg = match.group(1)
                        names.add(pkg)
                        names.add(pkg.replace("-", "_"))
                        names.add(pkg.replace("_", "-"))
                        break
    return names


def decode_le_u64_hex(hex_text: str) -> int | None:
    cleaned = hex_text.strip()
    if len(cleaned) != 16:
        return None
    try:
        return int.from_bytes(bytes.fromhex(cleaned), "little")
    except ValueError:
        return None


def index_fingerprints(
    fp_dir: Path,
) -> tuple[
    dict[str, tuple[str, str, list[str], list[int], set[str], int]],
    dict[int, set[str]],
]:
    entries: dict[str, tuple[str, str, list[str], list[int], set[str], int]] = {}
    by_fp_u64: dict[int, set[str]] = {}

    for child in fp_dir.iterdir():
        if not child.is_dir():
            continue
        match = HASH_DIR_RE.match(child.name)
        if not match:
            continue
        pkg, dir_hash = match.group(1), match.group(2)
        stems: list[str] = []
        dep_u64s: list[int] = []
        build_hashes: set[str] = set()
        newest_mtime = 0

        try:
            files = list(child.iterdir())
        except OSError:
            continue

        for f in files:
            try:
                mtime = f.lstat().st_mtime_ns
                if mtime > newest_mtime:
                    newest_mtime = mtime
            except OSError:
                continue

            if f.suffix == ".json":
                stem = f.stem
                stems.append(stem)
                hash_file = child / stem
                if hash_file.is_file():
                    try:
                        fp_u64 = decode_le_u64_hex(hash_file.read_text(encoding="ascii"))
                    except OSError:
                        fp_u64 = None
                    if fp_u64 is not None:
                        by_fp_u64.setdefault(fp_u64, set()).add(child.name)
                try:
                    data = json.loads(f.read_text(encoding="utf-8"))
                except (OSError, ValueError):
                    continue
                for dep in data.get("deps", []):
                    if isinstance(dep, list) and len(dep) >= 4 and isinstance(dep[3], int):
                        dep_u64s.append(dep[3])
                raw_json = json.dumps(data.get("local", []))
                for build_match in BUILD_OUT_RE.finditer(raw_json):
                    bmatch = HASH_DIR_RE.match(build_match.group(1))
                    if bmatch:
                        build_hashes.add(bmatch.group(2))

        entries[child.name] = (pkg, dir_hash, stems, dep_u64s, build_hashes, newest_mtime)

    return entries, by_fp_u64


def prune_keep_newest(
    profile_dir: Path, local_crates: set[str], dry_run: bool, stats: PruneStats
) -> None:
    fp_dir = profile_dir / ".fingerprint"
    if not fp_dir.is_dir():
        return

    entries, by_fp_u64 = index_fingerprints(fp_dir)
    if not entries:
        return

    newest_per_target: dict[tuple[str, str], tuple[int, str]] = {}
    for dir_name, (pkg, _dir_hash, stems, _deps, _builds, mtime) in entries.items():
        if pkg not in local_crates and pkg.replace("-", "_") not in local_crates:
            continue
        for stem in stems:
            key = (pkg, stem)
            current = newest_per_target.get(key)
            if current is None or mtime > current[0]:
                newest_per_target[key] = (mtime, dir_name)

    if not newest_per_target:
        sys.stderr.write(
            f"[semctx:prune] skip --keep-newest in {profile_dir}: no local crate fingerprints found\n"
        )
        return

    keep_dirs: set[str] = set()
    keep_hashes: set[str] = set()
    queue: deque[str] = deque()

    for _mtime, dir_name in newest_per_target.values():
        if dir_name not in keep_dirs:
            keep_dirs.add(dir_name)
            queue.append(dir_name)

    while queue:
        current = queue.popleft()
        entry = entries.get(current)
        if entry is None:
            continue
        _pkg, dir_hash, _stems, dep_u64s, build_hashes, _mtime = entry
        keep_hashes.add(dir_hash)
        keep_hashes.update(build_hashes)
        for dep_u64 in dep_u64s:
            for dep_dir in by_fp_u64.get(dep_u64, ()):
                if dep_dir not in keep_dirs:
                    keep_dirs.add(dep_dir)
                    queue.append(dep_dir)

    for child in list(fp_dir.iterdir()):
        if not child.is_dir():
            continue
        if HASH_DIR_RE.match(child.name) and child.name not in keep_dirs:
            remove_entry(child, dry_run, stats)

    deps_dir = profile_dir / "deps"
    if deps_dir.is_dir():
        for child in list(deps_dir.iterdir()):
            match = DEPS_HASH_RE.search(child.name)
            if match and match.group(1) not in keep_hashes:
                remove_entry(child, dry_run, stats)

    build_dir = profile_dir / "build"
    if build_dir.is_dir():
        for child in list(build_dir.iterdir()):
            match = HASH_DIR_RE.match(child.name)
            if match and match.group(2) not in keep_hashes:
                remove_entry(child, dry_run, stats)


def prune_incremental_cap(
    profile_dir: Path, cap_gb: float, dry_run: bool, stats: PruneStats
) -> None:
    if cap_gb <= 0:
        return
    inc_dir = profile_dir / "incremental"
    if not inc_dir.is_dir():
        return

    cap_bytes = int(cap_gb * (1024**3))
    items: list[tuple[int, int, Path]] = []
    total_bytes = 0
    for child in inc_dir.iterdir():
        size, newest_mtime = path_size_and_mtime(child)
        items.append((newest_mtime, size, child))
        total_bytes += size

    if total_bytes <= cap_bytes:
        return

    items.sort(key=lambda item: item[0])
    for _mtime, size, child in items:
        if total_bytes <= cap_bytes:
            break
        remove_entry(child, dry_run, stats)
        total_bytes -= size


def prune_by_age(
    profile_dir: Path, max_age_days: float, dry_run: bool, stats: PruneStats
) -> None:
    cutoff_ns = time.time_ns() - int(max_age_days * 86400 * 1_000_000_000)
    for sub in (".fingerprint", "deps", "build", "incremental"):
        sub_dir = profile_dir / sub
        if not sub_dir.is_dir():
            continue
        for child in list(sub_dir.iterdir()):
            _, newest_mtime = path_size_and_mtime(child)
            if newest_mtime > 0 and newest_mtime < cutoff_ns:
                remove_entry(child, dry_run, stats)


def prune_profile(
    profile_dir: Path,
    local_crates: set[str],
    keep_newest: bool,
    cap_gb: float,
    max_age_days: float | None,
    dry_run: bool,
) -> tuple[bool, str]:
    lock_path = profile_dir / ".cargo-lock"
    lock_fd: int | None = None
    try:
        if lock_path.exists():
            try:
                lock_fd = os.open(lock_path, os.O_RDWR)
            except OSError:
                lock_fd = os.open(lock_path, os.O_RDONLY)
            try:
                fcntl.flock(lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False, "skipped (active build or test lock)"

        stats = PruneStats()
        if keep_newest:
            prune_keep_newest(profile_dir, local_crates, dry_run, stats)
        if max_age_days is not None:
            prune_by_age(profile_dir, max_age_days, dry_run, stats)
        prune_incremental_cap(profile_dir, cap_gb, dry_run, stats)

        verb = "would remove" if dry_run else "removed"
        return (
            True,
            f"{verb} {stats.removed_entries} entries ({format_bytes(stats.reclaimed_bytes)})",
        )
    except OSError as exc:
        return False, f"skipped ({exc.strerror or exc})"
    finally:
        if lock_fd is not None:
            try:
                os.close(lock_fd)
            except OSError:
                pass


def list_worktrees(root: Path) -> list[Path]:
    res = subprocess.run(
        ["git", "worktree", "list", "--porcelain"],
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if res.returncode != 0:
        return [root]
    paths: list[Path] = []
    current_path: Path | None = None
    current_bare = False
    for line in res.stdout.decode("utf-8", errors="surrogateescape").splitlines():
        if not line:
            if current_path is not None and not current_bare:
                paths.append(current_path)
            current_path = None
            current_bare = False
            continue
        if line.startswith("worktree "):
            current_path = Path(line[len("worktree ") :])
        elif line == "bare":
            current_bare = True
    if current_path is not None and not current_bare:
        paths.append(current_path)
    return paths or [root]


def discover_profiles(target_dir: Path) -> list[Path]:
    profiles: list[Path] = []
    if not target_dir.is_dir():
        return profiles
    for child in sorted(target_dir.iterdir()):
        if not child.is_dir():
            continue
        if (child / ".fingerprint").is_dir() or (child / "incremental").is_dir():
            profiles.append(child)
    return profiles


def resolve_root(explicit: Path | None) -> Path:
    if explicit is not None:
        return explicit.resolve()
    res = subprocess.run(
        ["git", "rev-parse", "--show-toplevel"],
        cwd=Path.cwd(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if res.returncode == 0:
        top = res.stdout.decode("utf-8", errors="surrogateescape").strip()
        if top:
            return Path(top).resolve()
    return Path.cwd().resolve()


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Prune stale Cargo artifacts and cap incremental cache size in target.noindex."
    )
    parser.add_argument("--root", type=Path, default=None, help="Repository worktree root.")
    parser.add_argument(
        "--keep-newest",
        action="store_true",
        help="Keep only each local crate target's newest fingerprint and its referenced dependencies.",
    )
    parser.add_argument(
        "--cap-gb",
        type=float,
        default=4.0,
        help="Max incremental cache size per profile in GiB (LRU eviction; 0 disables).",
    )
    parser.add_argument(
        "--max-age-days",
        type=float,
        default=None,
        help="Remove artifacts older than this many days.",
    )
    parser.add_argument(
        "--all-worktrees",
        action="store_true",
        help="Prune target.noindex across all Git worktrees.",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Report what would be pruned without deleting anything.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    root = resolve_root(args.root)
    roots = list_worktrees(root) if args.all_worktrees else [root]

    for wt_root in roots:
        target_dir = wt_root / TARGET_DIR_NAME
        profiles = discover_profiles(target_dir)
        if not profiles:
            print(f"[semctx:prune] {wt_root}: no profiles under {TARGET_DIR_NAME}")
            continue
        local_crates = discover_local_crates(wt_root)
        for profile_dir in profiles:
            _ok, summary = prune_profile(
                profile_dir=profile_dir,
                local_crates=local_crates,
                keep_newest=args.keep_newest,
                cap_gb=args.cap_gb,
                max_age_days=args.max_age_days,
                dry_run=args.dry_run,
            )
            print(f"[semctx:prune] {wt_root} ({profile_dir.name}): {summary}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
