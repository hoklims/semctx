use std::fs;
use std::path::Path;
use std::process::Command;

use semctx_index_publication::capture_index_git_state;

fn git(root: &Path, args: &[&str]) -> Vec<u8> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn repository() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init", "-q", "-b", "main"]);
    git(root.path(), &["config", "user.name", "Fixture"]);
    git(
        root.path(),
        &["config", "user.email", "fixture@example.test"],
    );
    git(root.path(), &["config", "core.autocrlf", "false"]);
    let excludes = root.path().join(".git/empty-excludes");
    fs::write(&excludes, "").unwrap();
    git(
        root.path(),
        &["config", "core.excludesFile", excludes.to_str().unwrap()],
    );
    fs::write(root.path().join("source.ts"), "export const value = 1;\n").unwrap();
    git(root.path(), &["add", "source.ts"]);
    git(root.path(), &["commit", "-qm", "Initial"]);
    root
}

#[test]
fn captures_a_clean_repository_and_detects_untracked_content_changes() {
    let root = repository();
    let captured = capture_index_git_state(root.path());
    assert!(captured.is_ok(), "{captured:?}");
    let clean = captured.unwrap();
    assert_eq!(
        clean.head_commit.as_deref().unwrap().as_bytes(),
        git(root.path(), &["rev-parse", "HEAD"]).trim_ascii_end()
    );
    assert_eq!(
        clean.working_diff_hash.as_deref(),
        Some("sha256:21dba70935f8f14f59199087ee440e16bec5dc567d8449b2cedf0c59c592abb1")
    );
    assert!(clean.tracked_patch.is_empty());
    fs::write(root.path().join("new.ts"), "export const added = 1;\n").unwrap();
    let added = capture_index_git_state(root.path()).unwrap();
    assert_eq!(added.head_commit, clean.head_commit);
    assert_ne!(added.working_diff_hash, clean.working_diff_hash);
    assert!(added.tracked_patch.is_empty());
    fs::write(root.path().join("new.ts"), "export const added = 2;\n").unwrap();
    assert_ne!(capture_index_git_state(root.path()).unwrap(), added);
}

#[test]
fn refuses_git_conversion_attributes_before_executing_a_clean_filter() {
    let root = repository();
    fs::write(
        root.path().join(".gitattributes"),
        "source.ts filter=semctx-test\n",
    )
    .unwrap();
    git(
        root.path(),
        &[
            "config",
            "filter.semctx-test.clean",
            "echo executed > filter-invoked; cat",
        ],
    );
    fs::write(root.path().join("source.ts"), "export const value = 2;\n").unwrap();
    let observed = capture_index_git_state(root.path());
    assert!(!root.path().join("filter-invoked").exists(), "{observed:?}");
    let error = observed.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "unsupported Git conversion attributes");
}

#[test]
fn captures_staged_unstaged_renamed_deleted_and_binary_deltas() {
    let root = repository();
    let clean = capture_index_git_state(root.path()).unwrap();
    fs::write(root.path().join("source.ts"), "export const value = 2;\n").unwrap();
    let unstaged = capture_index_git_state(root.path()).unwrap();
    assert_ne!(unstaged.working_diff_hash, clean.working_diff_hash);
    assert!(String::from_utf8_lossy(&unstaged.tracked_patch).contains("+export const value = 2;"));
    git(root.path(), &["add", "source.ts"]);
    let staged = capture_index_git_state(root.path()).unwrap();
    assert_ne!(staged.working_diff_hash, unstaged.working_diff_hash);
    assert_eq!(staged.tracked_patch, unstaged.tracked_patch);
    fs::write(root.path().join("source.ts"), "export const value = 1;\n").unwrap();
    let restored = capture_index_git_state(root.path()).unwrap();
    assert_ne!(restored.working_diff_hash, staged.working_diff_hash);
    assert_ne!(restored.working_diff_hash, clean.working_diff_hash);
    assert!(restored.tracked_patch.is_empty());
    git(root.path(), &["reset", "--hard", "-q", "HEAD"]);
    git(root.path(), &["mv", "source.ts", "renamed file.ts"]);
    let renamed = capture_index_git_state(root.path()).unwrap();
    assert_ne!(renamed.working_diff_hash, clean.working_diff_hash);
    let patch = String::from_utf8_lossy(&renamed.tracked_patch);
    assert!(patch.contains("deleted file mode"));
    assert!(patch.contains("new file mode"));
    fs::write(root.path().join("renamed file.ts"), [0, 1, 2, 255]).unwrap();
    let binary = capture_index_git_state(root.path()).unwrap();
    assert_ne!(binary.working_diff_hash, renamed.working_diff_hash);
    assert!(String::from_utf8_lossy(&binary.tracked_patch).contains("GIT binary patch"));
    fs::remove_file(root.path().join("renamed file.ts")).unwrap();
    let deleted = capture_index_git_state(root.path()).unwrap();
    assert_ne!(deleted.working_diff_hash, binary.working_diff_hash);
    assert!(String::from_utf8_lossy(&deleted.tracked_patch).contains("deleted file mode"));
}

#[test]
fn excludes_only_database_runtime_files_and_keeps_renames_crossing_that_boundary() {
    let root = repository();
    let clean = capture_index_git_state(root.path()).unwrap();
    fs::create_dir(root.path().join(".semctx")).unwrap();
    for name in [
        "semctx.db",
        "semctx.db-shm",
        "semctx.db-wal",
        "semctx.db-journal",
    ] {
        fs::write(root.path().join(".semctx").join(name), [0, 1]).unwrap();
    }
    assert_eq!(capture_index_git_state(root.path()).unwrap(), clean);
    fs::write(root.path().join(".semctx/config.json"), "{}").unwrap();
    assert_ne!(capture_index_git_state(root.path()).unwrap(), clean);
    fs::remove_file(root.path().join(".semctx/config.json")).unwrap();
    fs::remove_file(root.path().join(".semctx/semctx.db")).unwrap();
    git(root.path(), &["mv", "source.ts", ".semctx/semctx.db"]);
    let renamed = capture_index_git_state(root.path()).unwrap();
    assert_ne!(renamed.working_diff_hash, clean.working_diff_hash);
    assert!(!renamed.tracked_patch.is_empty());
}

#[test]
fn captures_root_relative_paths_from_a_subdirectory_and_a_linked_worktree() {
    let root = repository();
    fs::create_dir(root.path().join("sub")).unwrap();
    fs::write(root.path().join("sub/kept.ts"), "kept\n").unwrap();
    git(root.path(), &["add", "sub/kept.ts"]);
    git(root.path(), &["commit", "-qm", "Subdirectory"]);
    let linked_parent = tempfile::tempdir().unwrap();
    let linked = linked_parent.path().join("linked");
    git(
        root.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    assert!(linked.join(".git").is_file());
    assert_eq!(
        capture_index_git_state(&linked).unwrap(),
        capture_index_git_state(root.path()).unwrap()
    );
    fs::write(root.path().join("new.ts"), "same\n").unwrap();
    let at_root = capture_index_git_state(root.path()).unwrap();
    fs::remove_file(root.path().join("new.ts")).unwrap();
    fs::write(root.path().join("sub/new.ts"), "same\n").unwrap();
    let in_subdirectory = capture_index_git_state(&root.path().join("sub")).unwrap();
    assert_eq!(in_subdirectory, at_root);
    fs::write(root.path().join("source.ts"), "outside\n").unwrap();
    assert_eq!(
        capture_index_git_state(&root.path().join("sub")).unwrap(),
        in_subdirectory
    );
    fs::write(root.path().join("sub/kept.ts"), "inside\n").unwrap();
    let changed = capture_index_git_state(&root.path().join("sub")).unwrap();
    assert!(String::from_utf8_lossy(&changed.tracked_patch).contains("+inside"));
    assert!(!String::from_utf8_lossy(&changed.tracked_patch).contains("outside"));
}

#[test]
fn distinguishes_non_git_and_unborn_repositories_from_invalid_git_state() {
    let root = tempfile::tempdir().unwrap();
    let absent = capture_index_git_state(root.path()).unwrap();
    assert_eq!(absent.head_commit, None);
    assert_eq!(absent.working_diff_hash, None);
    assert!(absent.tracked_patch.is_empty());
    git(root.path(), &["init", "-q", "-b", "main"]);
    fs::write(root.path().join("new.ts"), "new\n").unwrap();
    let untracked = capture_index_git_state(root.path()).unwrap();
    assert_eq!(untracked.head_commit, None);
    assert!(untracked.working_diff_hash.is_some());
    assert!(untracked.tracked_patch.is_empty());
    git(root.path(), &["add", "new.ts"]);
    assert_ne!(
        capture_index_git_state(root.path())
            .unwrap()
            .working_diff_hash,
        untracked.working_diff_hash
    );
    fs::write(root.path().join(".git/HEAD"), "broken\n").unwrap();
    assert!(capture_index_git_state(root.path()).is_err());
    assert!(capture_index_git_state(&root.path().join("missing")).is_err());
}

#[test]
fn refuses_submodules_and_handles_unmerged_paths() {
    let root = repository();
    fs::write(root.path().join(".gitmodules"), "").unwrap();
    assert!(capture_index_git_state(root.path()).is_err());
    fs::remove_file(root.path().join(".gitmodules")).unwrap();
    git(root.path(), &["checkout", "-qb", "other"]);
    fs::write(root.path().join("source.ts"), "other\n").unwrap();
    git(root.path(), &["commit", "-qam", "Other"]);
    git(root.path(), &["checkout", "-q", "main"]);
    fs::write(root.path().join("source.ts"), "main\n").unwrap();
    git(root.path(), &["commit", "-qam", "Main"]);
    let merged = Command::new("git")
        .current_dir(root.path())
        .args(["merge", "other"])
        .output()
        .unwrap();
    assert!(!merged.status.success());
    assert!(
        String::from_utf8_lossy(&git(root.path(), &["status", "--porcelain=v2"])).starts_with("u ")
    );
    let conflict = capture_index_git_state(root.path()).unwrap();
    assert!(String::from_utf8_lossy(&conflict.tracked_patch).contains("<<<<<<< HEAD"));
    fs::write(root.path().join("source.ts"), "resolution\n").unwrap();
    assert_ne!(capture_index_git_state(root.path()).unwrap(), conflict);
}

#[test]
fn retains_unicode_and_whitespace_paths_without_git_quoting() {
    let root = repository();
    for path in ["space name.ts", "é.ts", "😀.ts"] {
        fs::write(root.path().join(path), "same\n").unwrap();
    }
    let captured = capture_index_git_state(root.path()).unwrap();
    assert_eq!(capture_index_git_state(root.path()).unwrap(), captured);
    fs::rename(root.path().join("é.ts"), root.path().join("ê.ts")).unwrap();
    assert_ne!(capture_index_git_state(root.path()).unwrap(), captured);
}

#[cfg(unix)]
#[test]
fn binds_executable_modes_and_tracked_symlink_targets_and_refuses_untracked_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = repository();
    let ordinary = capture_index_git_state(root.path()).unwrap();
    fs::set_permissions(
        root.path().join("source.ts"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let executable = capture_index_git_state(root.path()).unwrap();
    assert_ne!(executable.working_diff_hash, ordinary.working_diff_hash);
    symlink("source.ts", root.path().join("link.ts")).unwrap();
    assert!(capture_index_git_state(root.path()).is_err());
    git(root.path(), &["add", "link.ts"]);
    git(root.path(), &["commit", "-qm", "Link"]);
    let before = capture_index_git_state(root.path()).unwrap();
    fs::remove_file(root.path().join("link.ts")).unwrap();
    symlink("missing.ts", root.path().join("link.ts")).unwrap();
    let error = capture_index_git_state(root.path()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(
        error.to_string(),
        "dangling tracked symlinks are unsupported by the freshness seal"
    );
    fs::remove_file(root.path().join("link.ts")).unwrap();
    fs::write(root.path().join("target.ts"), "target\n").unwrap();
    git(root.path(), &["add", "target.ts"]);
    symlink("target.ts", root.path().join("link.ts")).unwrap();
    assert_ne!(capture_index_git_state(root.path()).unwrap(), before);
    fs::remove_file(root.path().join("source.ts")).unwrap();
    fs::create_dir(root.path().join("source.ts")).unwrap();
    assert!(capture_index_git_state(root.path()).is_err());
}

#[cfg(unix)]
#[test]
fn captures_literal_backslashes_and_newlines_in_unix_filenames() {
    let root = repository();
    let clean = capture_index_git_state(root.path()).unwrap();
    fs::write(root.path().join("back\\slash.ts"), "same\n").unwrap();
    fs::write(root.path().join("line\nbreak.ts"), "same\n").unwrap();
    let added = capture_index_git_state(root.path());
    assert!(added.is_ok(), "{added:?}");
    assert_ne!(added.unwrap(), clean);
}
