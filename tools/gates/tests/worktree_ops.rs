#![cfg(test)]

#[cfg(target_os = "macos")]
use semctx_gates::worktree_ops::{lstat_times_ns, try_flock};
use semctx_gates::worktree_ops::{parse_worktree_list, set_times_nofollow};
#[cfg(target_os = "macos")]
use std::fs::OpenOptions;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "semctx-worktree-ops-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

fn run_gates(cwd: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_semctx-gates"));
    cmd.current_dir(cwd)
        .args(args)
        .env_remove("CI")
        .env_remove("SEMCTX_SEED_TARGET")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn run_cargo(cwd: &Path, args: &[&str]) -> Output {
    let out = Command::new("cargo")
        .current_dir(cwd)
        .args(args)
        .env("RUSTC_WRAPPER", "")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cargo {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[cfg(target_os = "macos")]
fn run_git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn parses_porcelain_worktree_list() {
    let raw = b"worktree /repo/main\nHEAD aaaa\nbranch refs/heads/main\n\nworktree /repo/wt\nHEAD bbbb\ndetached\n\nworktree /repo/bare\nbare\n";
    let parsed = parse_worktree_list(raw);
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[0].path, PathBuf::from("/repo/main"));
    assert_eq!(parsed[0].head.as_deref(), Some("aaaa"));
    assert!(!parsed[0].bare);
    assert!(parsed[2].bare);
}

fn setup_prune_fixture() -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
    let base = temp_dir("prune");
    let crate_dir = base.join("rust/demo");
    fs::create_dir_all(crate_dir.join("src")).unwrap();
    fs::write(
        base.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.95.0\"\n",
    )
    .unwrap();
    fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"semctx-demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        crate_dir.join("src/lib.rs"),
        "pub fn demo() -> i32 { 42 }\n",
    )
    .unwrap();
    run_cargo(
        &base,
        &[
            "build",
            "--manifest-path",
            "rust/demo/Cargo.toml",
            "--target-dir",
            "target.noindex",
        ],
    );

    let debug = base.join("target.noindex/debug");
    let stale_hash = "0123456789abcdef";
    let stale_fp = debug
        .join(".fingerprint")
        .join(format!("stale-dep-{stale_hash}"));
    fs::create_dir_all(&stale_fp).unwrap();
    fs::write(stale_fp.join("lib-stale_dep.json"), "{\"deps\":[]}").unwrap();
    let stale_dep = debug
        .join("deps")
        .join(format!("libstale_dep-{stale_hash}.rlib"));
    fs::write(&stale_dep, b"stale").unwrap();
    let stale_build = debug.join("build").join(format!("stale-dep-{stale_hash}"));
    fs::create_dir_all(&stale_build).unwrap();
    fs::write(stale_build.join("output"), b"stale").unwrap();

    let inc_old = debug.join("incremental/old-session");
    let inc_new = debug.join("incremental/new-session");
    fs::create_dir_all(&inc_old).unwrap();
    fs::create_dir_all(&inc_new).unwrap();
    fs::write(inc_old.join("blob"), vec![1u8; 128 * 1024]).unwrap();
    fs::write(inc_new.join("blob"), vec![2u8; 128 * 1024]).unwrap();
    let old_ns = 1_700_000_000_i128 * 1_000_000_000;
    set_times_nofollow(&inc_old.join("blob"), old_ns, old_ns);
    set_times_nofollow(&inc_old, old_ns, old_ns);
    (base, stale_fp, stale_dep, stale_build, inc_old, inc_new)
}

#[test]
fn prune_target_removes_stale_fingerprints_and_caps_incremental_lru() {
    let (base, stale_fp, stale_dep, stale_build, inc_old, inc_new) = setup_prune_fixture();
    let root_str = base.to_string_lossy().into_owned();

    let dry = run_gates(
        &base,
        &[
            "prune-target",
            "--root",
            &root_str,
            "--keep-newest",
            "--cap-gb",
            "0.0002",
            "--dry-run",
        ],
        &[],
    );
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(String::from_utf8_lossy(&dry.stdout).contains("would remove"));
    assert!(stale_fp.exists());

    let pruned = run_gates(
        &base,
        &[
            "prune-target",
            "--root",
            &root_str,
            "--keep-newest",
            "--cap-gb",
            "0.0002",
        ],
        &[],
    );
    assert!(
        pruned.status.success(),
        "{}",
        String::from_utf8_lossy(&pruned.stderr)
    );
    assert!(!stale_fp.exists());
    assert!(!stale_dep.exists());
    assert!(!stale_build.exists());
    if cfg!(unix) {
        assert!(!inc_old.exists());
        assert!(inc_new.exists());
    }

    let rebuild = run_cargo(
        &base,
        &[
            "build",
            "--manifest-path",
            "rust/demo/Cargo.toml",
            "--target-dir",
            "target.noindex",
        ],
    );
    assert!(!String::from_utf8_lossy(&rebuild.stderr).contains("Compiling semctx-demo"));
    let _ = fs::remove_dir_all(&base);
}

#[cfg(target_os = "macos")]
fn setup_seed_worktrees() -> (PathBuf, PathBuf, PathBuf) {
    let base = temp_dir("seed");
    let repo_a = base.join("wt-a");
    let repo_b = base.join("wt-b");
    fs::create_dir_all(repo_a.join("src")).unwrap();
    fs::write(
        repo_a.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.95.0\"\n",
    )
    .unwrap();
    fs::write(
        repo_a.join("Cargo.toml"),
        "[package]\nname = \"semctx\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        repo_a.join("src/lib.rs"),
        "pub fn untouched() -> i32 { 1 }\npub mod changed;\n",
    )
    .unwrap();
    fs::write(
        repo_a.join("src/changed.rs"),
        "pub fn value() -> i32 { 1 }\n",
    )
    .unwrap();
    fs::write(
        repo_a.join(".gitignore"),
        "target.noindex/\ntarget.noindex.seeding/\n",
    )
    .unwrap();

    run_git(&repo_a, &["init", "-q"]);
    run_git(&repo_a, &["add", "."]);
    run_git(&repo_a, &["commit", "-qm", "init"]);
    let past_ns = 1_700_000_000_i128 * 1_000_000_000;
    set_times_nofollow(&repo_a.join("src/lib.rs"), past_ns, past_ns);
    set_times_nofollow(&repo_a.join("src/changed.rs"), past_ns, past_ns);
    run_cargo(&repo_a, &["check", "--target-dir", "target.noindex"]);

    let repo_b_str = repo_b.to_string_lossy().into_owned();
    run_git(
        &repo_a,
        &["worktree", "add", "-q", "-b", "branch-b", &repo_b_str],
    );
    fs::write(
        repo_b.join("src/changed.rs"),
        "pub fn value() -> i32 { 2 }\n",
    )
    .unwrap();
    run_git(&repo_b, &["add", "src/changed.rs"]);
    run_git(&repo_b, &["commit", "-qm", "change one file"]);
    (base, repo_a, repo_b)
}

#[cfg(target_os = "macos")]
#[test]
fn seed_target_clones_cow_aligns_mtimes_and_skips_active_lock() {
    let (base, repo_a, repo_b) = setup_seed_worktrees();
    let repo_b_str = repo_b.to_string_lossy().into_owned();

    assert!(
        run_gates(
            &repo_b,
            &["seed-target", "--root", &repo_b_str],
            &[("CI", "1")]
        )
        .status
        .success()
    );
    assert!(!repo_b.join("target.noindex/debug").exists());

    assert!(
        run_gates(
            &repo_b,
            &["seed-target", "--root", &repo_b_str],
            &[("SEMCTX_SEED_TARGET", "0")]
        )
        .status
        .success()
    );
    assert!(!repo_b.join("target.noindex/debug").exists());

    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(repo_a.join("target.noindex/debug/.cargo-lock"))
        .unwrap();
    assert!(try_flock(&lock_file, true).unwrap());
    let locked = run_gates(&repo_b, &["seed-target", "--root", &repo_b_str], &[]);
    assert!(locked.status.success());
    assert!(String::from_utf8_lossy(&locked.stderr).contains("active build holds .cargo-lock"));
    assert!(!repo_b.join("target.noindex/debug").exists());
    drop(lock_file);

    let seeded = run_gates(&repo_b, &["seed-target", "--root", &repo_b_str], &[]);
    assert!(
        seeded.status.success(),
        "{}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    assert!(repo_b.join("target.noindex/debug/.fingerprint").exists());

    let (_, mtime_a, _) = lstat_times_ns(&repo_a.join("src/lib.rs")).unwrap();
    let (_, mtime_b, _) = lstat_times_ns(&repo_b.join("src/lib.rs")).unwrap();
    assert_eq!(mtime_a, mtime_b);
    let (_, changed_b, _) = lstat_times_ns(&repo_b.join("src/changed.rs")).unwrap();
    assert!(changed_b > mtime_b + 1_000_000_000);

    let build_b = run_cargo(&repo_b, &["check", "--target-dir", "target.noindex"]);
    assert!(String::from_utf8_lossy(&build_b.stderr).contains("Checking semctx"));
    let _ = fs::remove_dir_all(&base);
}
