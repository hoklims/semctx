#!/usr/bin/env python3
from __future__ import annotations

import argparse
import fcntl
import os
import re
import shutil
import stat
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

TARGET_DIR_NAME = "target.noindex"
STAGING_DIR_NAME = "target.noindex.seeding"
MAIN_PRODUCT_CRATE = "semctx"
MAIN_PRODUCT_FINGERPRINT_RE = re.compile(rf"^{re.escape(MAIN_PRODUCT_CRATE)}-[0-9a-f]{{16}}$")


@dataclass(frozen=True)
class WorktreeInfo:
    path: Path
    head: str | None
    bare: bool


@dataclass(frozen=True)
class Candidate:
    worktree: WorktreeInfo
    diff_count: int
    latest_mtime_ns: int


def warn(message: str) -> None:
    sys.stderr.write(f"[semctx:seed] {message}\n")


def run_git(cwd: Path, args: list[str]) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ["git", *args],
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )


def is_apfs(path: Path) -> bool:
    if sys.platform != "darwin":
        return False
    probe = subprocess.run(
        ["df", "-T", "apfs", str(path)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    return probe.returncode == 0


def parse_worktree_list(raw: bytes) -> list[WorktreeInfo]:
    worktrees: list[WorktreeInfo] = []
    current_path: Path | None = None
    current_head: str | None = None
    current_bare = False

    def flush() -> None:
        nonlocal current_path, current_head, current_bare
        if current_path is not None:
            worktrees.append(
                WorktreeInfo(path=current_path, head=current_head, bare=current_bare)
            )
        current_path = None
        current_head = None
        current_bare = False

    for line in raw.decode("utf-8", errors="surrogateescape").splitlines():
        if not line:
            flush()
            continue
        if line.startswith("worktree "):
            flush()
            current_path = Path(line[len("worktree ") :])
        elif line.startswith("HEAD "):
            current_head = line[len("HEAD ") :].strip()
        elif line == "bare":
            current_bare = True
    flush()
    return worktrees


def find_completed_main_product_mtime(fingerprint_dir: Path) -> int | None:
    latest: int | None = None
    try:
        entries = list(fingerprint_dir.iterdir())
    except OSError:
        return None
    for entry in entries:
        if not MAIN_PRODUCT_FINGERPRINT_RE.match(entry.name):
            continue
        try:
            if not entry.is_dir():
                continue
            for child in entry.iterdir():
                if child.name.startswith("dep-"):
                    mtime_ns = child.lstat().st_mtime_ns
                    if latest is None or mtime_ns > latest:
                        latest = mtime_ns
        except OSError:
            continue
    return latest


def read_toolchain(root: Path) -> bytes | None:
    toolchain = root / "rust-toolchain.toml"
    try:
        return toolchain.read_bytes()
    except OSError:
        return None


def compute_diff_count(dst_root: Path, src_head: str | None, dst_head: str | None) -> int:
    if not src_head or not dst_head:
        return 10**9
    if src_head == dst_head:
        return 0
    res = run_git(dst_root, ["diff", "--name-only", src_head, dst_head])
    if res.returncode != 0:
        return 10**9
    lines = [line for line in res.stdout.splitlines() if line]
    return len(lines)


def clone_cow_target(src_target: Path, dst_root: Path) -> None:
    staging = dst_root / STAGING_DIR_NAME
    dst_target = dst_root / TARGET_DIR_NAME

    if staging.exists():
        shutil.rmtree(staging, ignore_errors=True)
    staging.mkdir(parents=True, exist_ok=True)

    try:
        for meta_name in (".rustc_info.json", "CACHEDIR.TAG"):
            src_meta = src_target / meta_name
            if src_meta.is_file():
                subprocess.run(
                    ["cp", "-cp", str(src_meta), str(staging / meta_name)],
                    check=True,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.PIPE,
                )

        subprocess.run(
            ["cp", "-cpR", str(src_target / "debug"), str(staging / "debug")],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )

        if not dst_target.exists():
            os.replace(staging, dst_target)
        else:
            for meta_name in (".rustc_info.json", "CACHEDIR.TAG"):
                staged_meta = staging / meta_name
                dst_meta = dst_target / meta_name
                if staged_meta.exists() and not dst_meta.exists():
                    os.replace(staged_meta, dst_meta)
            os.replace(staging / "debug", dst_target / "debug")
            shutil.rmtree(staging, ignore_errors=True)
    except Exception:
        shutil.rmtree(staging, ignore_errors=True)
        raise


def read_tracked_blobs(repo_root: Path) -> tuple[dict[str, tuple[str, str]], set[str]]:
    res = run_git(repo_root, ["ls-files", "-s", "-z"])
    if res.returncode != 0:
        raise RuntimeError(f"git ls-files failed in {repo_root}")
    blobs: dict[str, tuple[str, str]] = {}
    conflicted: set[str] = set()
    for entry in res.stdout.split(b"\x00"):
        if not entry:
            continue
        meta, sep, raw_path = entry.partition(b"\t")
        if not sep:
            continue
        parts = meta.decode("ascii", errors="replace").split()
        if len(parts) < 3:
            continue
        mode, oid, stage = parts[0], parts[1], parts[2]
        relpath = raw_path.decode("utf-8", errors="surrogateescape")
        if stage != "0":
            conflicted.add(relpath)
            blobs.pop(relpath, None)
        elif relpath not in conflicted:
            blobs[relpath] = (mode, oid)
    return blobs, conflicted


def read_dirty_paths(repo_root: Path) -> set[str]:
    res = run_git(repo_root, ["status", "--porcelain", "-z", "--untracked-files=all"])
    if res.returncode != 0:
        raise RuntimeError(f"git status failed in {repo_root}")
    dirty: set[str] = set()
    tokens = res.stdout.split(b"\x00")
    index = 0
    while index < len(tokens):
        token = tokens[index]
        index += 1
        if len(token) < 4:
            continue
        status_xy = token[:2].decode("ascii", errors="replace")
        relpath = token[3:].decode("utf-8", errors="surrogateescape")
        dirty.add(relpath)
        if "R" in status_xy or "C" in status_xy:
            if index < len(tokens) and tokens[index]:
                old_path = tokens[index].decode("utf-8", errors="surrogateescape")
                dirty.add(old_path)
            index += 1
    return dirty


def set_utime_nofollow(path: Path, atime_ns: int, mtime_ns: int) -> None:
    try:
        os.utime(path, ns=(atime_ns, mtime_ns), follow_symlinks=False)
    except (OSError, NotImplementedError):
        pass


def ancestor_dirs(relpath: str) -> list[str]:
    parts = relpath.split("/")
    return ["/".join(parts[:i]) for i in range(1, len(parts))]


def align_mtimes(src_root: Path, dst_root: Path, now_ns: int) -> tuple[int, int]:
    src_tracked, src_conflicted = read_tracked_blobs(src_root)
    dst_tracked, dst_conflicted = read_tracked_blobs(dst_root)
    src_dirty = read_dirty_paths(src_root) | src_conflicted
    dst_dirty = read_dirty_paths(dst_root) | dst_conflicted

    all_dst_files = set(dst_tracked.keys()) | dst_dirty
    candidate_dirs: set[str] = set()
    dirty_dirs: set[str] = set()
    matched = 0
    touched = 0

    for relpath in all_dst_files:
        dst_file = dst_root / relpath
        ancestors = ancestor_dirs(relpath)
        try:
            dst_stat = dst_file.lstat()
        except OSError:
            dirty_dirs.update(ancestors)
            continue

        if stat.S_ISDIR(dst_stat.st_mode):
            dirty_dirs.add(relpath)
            dirty_dirs.update(ancestors)
            continue

        is_identical_clean = (
            relpath in src_tracked
            and relpath in dst_tracked
            and src_tracked[relpath] == dst_tracked[relpath]
            and relpath not in src_dirty
            and relpath not in dst_dirty
        )
        if is_identical_clean:
            src_file = src_root / relpath
            try:
                src_stat = src_file.lstat()
            except OSError:
                is_identical_clean = False
            else:
                set_utime_nofollow(dst_file, src_stat.st_atime_ns, src_stat.st_mtime_ns)
                candidate_dirs.update(ancestors)
                matched += 1

        if not is_identical_clean:
            set_utime_nofollow(dst_file, now_ns, now_ns)
            dirty_dirs.update(ancestors)
            touched += 1

    for missing_in_dst in (set(src_tracked.keys()) - set(dst_tracked.keys())) | (
        src_dirty - all_dst_files
    ):
        dirty_dirs.update(ancestor_dirs(missing_in_dst))

    all_dirs = sorted(
        candidate_dirs | dirty_dirs,
        key=lambda rel: rel.count("/"),
        reverse=True,
    )
    for rel_dir in all_dirs:
        dst_dir = dst_root / rel_dir
        try:
            if not stat.S_ISDIR(dst_dir.lstat().st_mode):
                continue
        except OSError:
            continue
        if rel_dir in dirty_dirs:
            set_utime_nofollow(dst_dir, now_ns, now_ns)
        else:
            src_dir = src_root / rel_dir
            try:
                src_stat = src_dir.lstat()
            except OSError:
                set_utime_nofollow(dst_dir, now_ns, now_ns)
                continue
            if stat.S_ISDIR(src_stat.st_mode):
                set_utime_nofollow(dst_dir, src_stat.st_atime_ns, src_stat.st_mtime_ns)
            else:
                set_utime_nofollow(dst_dir, now_ns, now_ns)

    return matched, touched


def try_seed_from_candidate(candidate: Candidate, dst_root: Path) -> tuple[bool, str]:
    src_root = candidate.worktree.path
    src_target = src_root / TARGET_DIR_NAME
    lock_path = src_target / "debug" / ".cargo-lock"
    lock_fd: int | None = None

    try:
        if lock_path.exists():
            try:
                lock_fd = os.open(lock_path, os.O_RDONLY)
            except OSError as exc:
                return False, f"cannot open .cargo-lock ({exc.strerror or exc})"
            try:
                fcntl.flock(lock_fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
            except BlockingIOError:
                return False, "active build holds .cargo-lock"
            except OSError as exc:
                return False, f"cannot flock .cargo-lock ({exc.strerror or exc})"

        clone_cow_target(src_target, dst_root)
    except subprocess.CalledProcessError as exc:
        stderr = (exc.stderr or b"").decode("utf-8", errors="replace").strip()
        return False, f"CoW clone failed ({stderr or exc.returncode})"
    except OSError as exc:
        return False, f"CoW clone failed ({exc.strerror or exc})"
    finally:
        if lock_fd is not None:
            try:
                os.close(lock_fd)
            except OSError:
                pass

    now_ns = max(time.time_ns(), candidate.latest_mtime_ns + 1_000_000)
    try:
        matched, touched = align_mtimes(src_root, dst_root, now_ns)
    except Exception as exc:
        return True, f"seeded from {src_root} (mtime alignment warning: {exc})"
    return (
        True,
        f"seeded from {src_root} (diff={candidate.diff_count}, aligned={matched}, touched={touched})",
    )


def seed_worktree(dst_root: Path) -> None:
    if os.environ.get("CI"):
        return
    if os.environ.get("SEMCTX_SEED_TARGET") == "0":
        return
    if (dst_root / TARGET_DIR_NAME / "debug").exists():
        return
    if not is_apfs(dst_root):
        warn(f"skipped: {dst_root} is not on macOS APFS")
        return

    wt_res = run_git(dst_root, ["worktree", "list", "--porcelain"])
    if wt_res.returncode != 0:
        stderr = wt_res.stderr.decode("utf-8", errors="replace").strip()
        warn(f"skipped: git worktree list failed ({stderr or wt_res.returncode})")
        return

    dst_resolved = dst_root.resolve()
    dst_toolchain = read_toolchain(dst_resolved)
    worktrees = parse_worktree_list(wt_res.stdout)

    dst_head: str | None = None
    for wt in worktrees:
        try:
            if wt.path.resolve() == dst_resolved:
                dst_head = wt.head
                break
        except OSError:
            continue
    if dst_head is None:
        head_res = run_git(dst_resolved, ["rev-parse", "HEAD"])
        if head_res.returncode == 0:
            dst_head = head_res.stdout.decode("ascii", errors="replace").strip()

    reasons: list[tuple[str, str]] = []
    candidates: list[Candidate] = []

    for wt in worktrees:
        if wt.bare:
            continue
        try:
            src_resolved = wt.path.resolve()
        except OSError as exc:
            reasons.append((str(wt.path), f"unresolvable path ({exc})"))
            continue
        if src_resolved == dst_resolved:
            continue

        fp_dir = src_resolved / TARGET_DIR_NAME / "debug" / ".fingerprint"
        if not fp_dir.is_dir():
            reasons.append((str(src_resolved), f"missing {TARGET_DIR_NAME}/debug/.fingerprint"))
            continue

        src_toolchain = read_toolchain(src_resolved)
        if src_toolchain != dst_toolchain:
            reasons.append((str(src_resolved), "rust-toolchain.toml differs"))
            continue

        latest_mtime_ns = find_completed_main_product_mtime(fp_dir)
        if latest_mtime_ns is None:
            reasons.append(
                (str(src_resolved), f"no completed {MAIN_PRODUCT_CRATE} fingerprint dep-*")
            )
            continue

        diff_count = compute_diff_count(dst_resolved, wt.head, dst_head)
        candidates.append(
            Candidate(
                worktree=WorktreeInfo(path=src_resolved, head=wt.head, bare=False),
                diff_count=diff_count,
                latest_mtime_ns=latest_mtime_ns,
            )
        )

    candidates.sort(key=lambda item: (item.diff_count, -item.latest_mtime_ns))

    for candidate in candidates:
        ok, detail = try_seed_from_candidate(candidate, dst_resolved)
        if ok:
            sys.stderr.write(f"[semctx:seed] {detail}\n")
            return
        reasons.append((str(candidate.worktree.path), detail))

    if not reasons:
        warn("skipped: no sibling worktrees available")
        return
    warn("could not seed target.noindex from any sibling worktree:")
    for path_label, reason in reasons:
        warn(f"  - {path_label}: {reason}")


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Copy-on-Write seed target.noindex/debug from a sibling Git worktree on APFS."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=None,
        help="Destination worktree root (defaults to current Git top-level or cwd).",
    )
    return parser.parse_args(argv)


def resolve_root(explicit: Path | None) -> Path:
    if explicit is not None:
        return explicit.resolve()
    res = run_git(Path.cwd(), ["rev-parse", "--show-toplevel"])
    if res.returncode == 0:
        top = res.stdout.decode("utf-8", errors="surrogateescape").strip()
        if top:
            return Path(top).resolve()
    return Path.cwd().resolve()


def main(argv: list[str] | None = None) -> int:
    try:
        args = parse_args(sys.argv[1:] if argv is None else argv)
        seed_worktree(resolve_root(args.root))
    except Exception as exc:
        warn(f"skipped due to unexpected error: {exc}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
