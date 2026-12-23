use semctx_verification_state_native::capture_verification_git_state;
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join(".git/nonexistent-config"))
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn fixture() -> tempfile::TempDir {
    fixture_with_format("sha1")
}

fn fixture_with_format(format: &str) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(
        root,
        &[
            "init",
            "-q",
            &format!("--object-format={format}"),
            "-b",
            "main",
        ],
    );
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.test"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
        ("core.excludesFile", ".git/nonexistent-excludes"),
        ("core.attributesFile", ".git/nonexistent-attributes"),
    ] {
        git(root, &["config", key, value]);
    }
    fs::write(root.join("tracked.txt"), "original\n").unwrap();
    git(root, &["add", "--", "tracked.txt"]);
    git(root, &["commit", "-qm", "fixture"]);
    directory
}

#[test]
fn observes_staged_and_untracked_bytes_without_authorizing_recording() {
    let directory = fixture();
    let root = directory.path();
    let original = capture_verification_git_state(root).unwrap();
    fs::write(root.join("tracked.txt"), "staged\n").unwrap();
    git(root, &["add", "--", "tracked.txt"]);
    fs::write(root.join("tracked.txt"), "working\n").unwrap();
    fs::write(root.join("extra.txt"), "new\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();

    let state = capture_verification_git_state(root).unwrap();

    assert_eq!(
        state["contentStateHash"],
        "sha256:fb4f939bfce9c6aae4a118927b3955b29168e57f93933937544b0d3fb27d6864"
    );
    assert_eq!(
        state["repositoryStateHash"],
        "sha256:b17c48e12ca8ba811fe03699f522783f2b78d4dc1225e403ffab4f56ede15551"
    );
    assert_ne!(state["contentStateHash"], original["contentStateHash"]);
    assert_ne!(state["indexStateHash"], original["indexStateHash"]);
    assert_eq!(state["headTreeHash"], original["headTreeHash"]);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert!(semctx_verification_state_native::capture_recordable_git_observation(root).is_err());
}

#[test]
fn observes_hidden_edits_missing_files_and_sparse_index_content() {
    let directory = fixture();
    let root = directory.path();
    let original = capture_verification_git_state(root).unwrap();
    assert_eq!(
        original["contentStateHash"],
        "sha256:cb0f515733f668aaed2b19e397cd70378fde508f37a2aebacd6d2f589962db7b"
    );
    git(root, &["update-index", "--assume-unchanged", "tracked.txt"]);
    fs::write(root.join("tracked.txt"), "hidden\n").unwrap();
    let hidden = capture_verification_git_state(root).unwrap();
    assert_eq!(hidden["analyzedSourceHash"], original["analyzedSourceHash"]);
    assert_ne!(hidden["contentStateHash"], original["contentStateHash"]);
    assert_ne!(
        hidden["repositoryStateHash"],
        original["repositoryStateHash"]
    );
    assert_eq!(hidden["indexStateHash"], original["indexStateHash"]);
    git(
        root,
        &["update-index", "--no-assume-unchanged", "tracked.txt"],
    );
    git(root, &["restore", "--", "tracked.txt"]);
    git(root, &["update-index", "--skip-worktree", "tracked.txt"]);
    fs::remove_file(root.join("tracked.txt")).unwrap();
    let sparse = capture_verification_git_state(root).unwrap();
    assert_eq!(sparse["contentStateHash"], original["contentStateHash"]);
    assert_eq!(
        sparse["repositoryStateHash"],
        original["repositoryStateHash"]
    );
    git(root, &["update-index", "--no-skip-worktree", "tracked.txt"]);
    let missing = capture_verification_git_state(root).unwrap();
    assert_eq!(
        missing["contentStateHash"],
        "sha256:d259ae36b5f26a1c695030aabf56f4b4e16adba9710e39776b30d6bbee36ccd8"
    );
    assert_eq!(
        missing["repositoryStateHash"],
        "sha256:49062baed1c6ccbbfeb3a4000c83aeff7cf65314c7a2e56dff9d2d18b984914a"
    );
    assert_eq!(missing["indexStateHash"], original["indexStateHash"]);
}

#[test]
fn distinguishes_worktree_bytes_from_git_clean_conversion() {
    let directory = fixture();
    let root = directory.path();
    let original = capture_verification_git_state(root).unwrap();
    git(root, &["config", "core.autocrlf", "true"]);
    fs::remove_file(root.join("tracked.txt")).unwrap();
    git(root, &["checkout-index", "--force", "--", "tracked.txt"]);
    assert_eq!(fs::read(root.join("tracked.txt")).unwrap(), b"original\r\n");
    let checkout = capture_verification_git_state(root).unwrap();
    assert_ne!(checkout["contentStateHash"], original["contentStateHash"]);
    assert_eq!(
        checkout["repositoryStateHash"],
        original["repositoryStateHash"]
    );
    fs::write(
        root.join(".git/info/attributes"),
        "tracked.txt text eol=lf\n",
    )
    .unwrap();
    fs::write(root.join("tracked.txt"), "dirty\r\n").unwrap();
    let dirty = capture_verification_git_state(root).unwrap();
    assert_eq!(
        dirty["repositoryStateHash"],
        "sha256:e7341c446433c45625f9c7861fa8d32482952432d0664e03b186a3ce1fb5711b"
    );
    fs::write(root.join("tracked.txt"), "dirty\n").unwrap();
    let lf = capture_verification_git_state(root).unwrap();
    assert_eq!(dirty["repositoryStateHash"], lf["repositoryStateHash"]);
    assert_ne!(dirty["contentStateHash"], lf["contentStateHash"]);
    fs::write(
        root.join(".git/info/attributes"),
        "tracked.txt filter=unset\n",
    )
    .unwrap();
    assert_eq!(
        capture_verification_git_state(root).unwrap()["repositoryStateHash"],
        lf["repositoryStateHash"]
    );
}

#[test]
fn conversion_failure_refuses_without_changing_tracked_content_or_index() {
    let directory = fixture();
    let root = directory.path();
    git(root, &["config", "filter.broken.clean", "exit 1"]);
    git(root, &["config", "filter.broken.required", "true"]);
    fs::write(
        root.join(".git/info/attributes"),
        "tracked.txt filter=broken\n",
    )
    .unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let error = capture_verification_git_state(root).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Git verification command failed")
            || error.to_string().contains("Git clean conversion failed"),
        "{error}"
    );
    assert_eq!(fs::read(root.join("tracked.txt")).unwrap(), b"original\n");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[cfg(unix)]
#[test]
fn observes_mode_changes_and_symlink_targets_including_broken_targets() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let directory = fixture();
    let root = directory.path();
    let original = capture_verification_git_state(root).unwrap();
    git(root, &["config", "core.filemode", "false"]);
    fs::set_permissions(root.join("tracked.txt"), fs::Permissions::from_mode(0o755)).unwrap();
    let executable = capture_verification_git_state(root).unwrap();
    assert_ne!(executable["contentStateHash"], original["contentStateHash"]);
    assert_ne!(
        executable["repositoryStateHash"],
        original["repositoryStateHash"]
    );
    assert_eq!(executable["indexStateHash"], original["indexStateHash"]);
    fs::set_permissions(root.join("tracked.txt"), fs::Permissions::from_mode(0o644)).unwrap();
    symlink("tracked.txt", root.join("link")).unwrap();
    git(root, &["add", "--", "link"]);
    git(root, &["commit", "-qm", "link"]);
    let linked = capture_verification_git_state(root).unwrap();
    fs::remove_file(root.join("link")).unwrap();
    fs::write(root.join("link"), "tracked.txt").unwrap();
    git(root, &["config", "core.symlinks", "false"]);
    let emulated = capture_verification_git_state(root).unwrap();
    assert_eq!(emulated["contentStateHash"], linked["contentStateHash"]);
    assert_eq!(
        emulated["repositoryStateHash"],
        linked["repositoryStateHash"]
    );
    fs::remove_file(root.join("link")).unwrap();
    symlink("missing", root.join("link")).unwrap();
    symlink("also-missing", root.join("untracked-link")).unwrap();
    let broken = capture_verification_git_state(root).unwrap();
    assert_ne!(broken["contentStateHash"], linked["contentStateHash"]);
    assert_ne!(broken["repositoryStateHash"], linked["repositoryStateHash"]);
}

#[test]
fn observes_uninitialized_and_initialized_unchanged_gitlinks() {
    let directory = fixture();
    let root = directory.path();
    let nested = root.join("sub");
    fs::create_dir(&nested).unwrap();
    git(
        &nested,
        &["init", "-q", "--object-format=sha1", "-b", "main"],
    );
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.test"),
        ("commit.gpgsign", "false"),
    ] {
        git(&nested, &["config", key, value]);
    }
    fs::write(nested.join("file"), "nested\n").unwrap();
    git(&nested, &["add", "--", "file"]);
    git(&nested, &["commit", "-qm", "nested"]);
    let nested_head = git(&nested, &["rev-parse", "HEAD"]);
    git(
        root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{nested_head},sub"),
        ],
    );
    git(root, &["commit", "-qm", "gitlink"]);
    let linked = capture_verification_git_state(root).unwrap();
    assert_eq!(linked["repositoryStateHash"], linked["indexStateHash"]);
    fs::write(nested.join("file"), "changed\n").unwrap();
    assert!(capture_verification_git_state(root).is_err());
    fs::remove_dir_all(&nested).unwrap();
    fs::create_dir(&nested).unwrap();
    let uninitialized = capture_verification_git_state(root).unwrap();
    assert_eq!(
        uninitialized["contentStateHash"],
        linked["contentStateHash"]
    );
    assert_eq!(
        uninitialized["repositoryStateHash"],
        linked["repositoryStateHash"]
    );
}

#[test]
fn refuses_missing_head_and_unmerged_index_entries() {
    let empty = tempfile::tempdir().unwrap();
    assert!(capture_verification_git_state(empty.path()).is_err());
    git(empty.path(), &["init", "-q"]);
    assert!(capture_verification_git_state(empty.path()).is_err());
    let directory = fixture();
    let root = directory.path();
    git(root, &["checkout", "-qb", "other"]);
    fs::write(root.join("tracked.txt"), "other\n").unwrap();
    git(root, &["commit", "-qam", "other"]);
    git(root, &["checkout", "-q", "main"]);
    fs::write(root.join("tracked.txt"), "main\n").unwrap();
    git(root, &["commit", "-qam", "main"]);
    let merge = Command::new("git")
        .current_dir(root)
        .args(["merge", "other"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let error = capture_verification_git_state(root).unwrap_err();
    assert!(
        error.to_string().contains("unmerged Git index entry"),
        "{error}"
    );
}

#[test]
fn preserves_content_identity_in_a_linked_worktree() {
    let directory = fixture();
    let root = directory.path();
    let original = capture_verification_git_state(root).unwrap();
    let linked = tempfile::tempdir().unwrap();
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.path().to_str().unwrap(),
            "HEAD",
        ],
    );
    assert_eq!(
        capture_verification_git_state(linked.path()).unwrap(),
        original
    );
}

#[test]
fn preserves_committed_cr_bytes_when_git_reports_no_unstaged_change() {
    let directory = fixture();
    let root = directory.path();
    fs::write(root.join("tracked.txt"), "committed\r\n").unwrap();
    git(root, &["add", "--", "tracked.txt"]);
    git(root, &["commit", "-qm", "CR bytes"]);
    let original = capture_verification_git_state(root).unwrap();
    git(root, &["config", "core.autocrlf", "true"]);
    let converted = capture_verification_git_state(root).unwrap();
    assert_eq!(converted["contentStateHash"], original["contentStateHash"]);
    assert_eq!(
        converted["repositoryStateHash"],
        original["repositoryStateHash"]
    );
    assert_eq!(
        converted["indexStateHash"],
        converted["repositoryStateHash"]
    );
}

#[test]
fn uses_utf16_path_order_and_the_repository_object_format() {
    for format in ["sha1", "sha256"] {
        let directory = fixture_with_format(format);
        let root = directory.path();
        for path in ["\u{e000}.txt", "\u{10000}.txt"] {
            fs::write(root.join(path), "path\n").unwrap();
        }
        git(root, &["add", "--", "."]);
        git(root, &["commit", "-qm", "ordered paths"]);
        let state = capture_verification_git_state(root).unwrap();
        assert_eq!(
            state["contentStateHash"],
            "sha256:9fee4839e6084d90ce9ab93cc6a3d7c5c32a6dfd78c42c9d50fcb3cb33401311"
        );
        assert_eq!(state["repositoryStateHash"], state["indexStateHash"]);
        assert_eq!(state["repositoryStateHash"], state["headTreeHash"]);
        assert_eq!(
            state["headCommit"].as_str().unwrap().len(),
            if format == "sha1" { 40 } else { 64 }
        );
    }
}

#[test]
fn batched_stdin_check_attr_handles_large_inventories_and_refuses_late_conversion() {
    let directory = fixture_with_format("sha1");
    let root = directory.path();
    fs::create_dir_all(root.join("packages/mod")).unwrap();
    for i in 0..80 {
        let path = root.join(format!("packages/mod/file_{i:03}.ts"));
        fs::write(path, format!("export const v{i} = {i};\n")).unwrap();
    }
    // Include an unchanged binary-like file with CR bytes to exercise the raw-blob fast path.
    fs::write(
        root.join("packages/mod/asset.bin"),
        b"PNG\r\n\x1a\n\x00\r\xff",
    )
    .unwrap();
    git(root, &["add", "--", "."]);
    git(root, &["commit", "-qm", "batch inventory"]);

    let general = semctx_verification_state_native::capture_recordable_verification_git_state(root)
        .expect("batched general verification state should succeed");
    assert_eq!(general["repositoryStateHash"], general["indexStateHash"]);
    let (legacy, patch) =
        semctx_verification_state_native::capture_recordable_git_observation(root)
            .expect("batched legacy verification state should succeed");
    assert!(patch.is_empty());
    assert_eq!(legacy["contentStateHash"], general["contentStateHash"]);

    // Adding an untracked file causes fail-fast refusal, while gitignoring it allows recording.
    fs::write(root.join("scratch.tmp"), "untracked\n").unwrap();
    let refused = semctx_verification_state_native::check_recordable_git_inputs(root).unwrap_err();
    assert!(semctx_verification_state_native::is_recordable_git_refusal(
        &refused
    ));
    assert!(refused.to_string().contains("scratch.tmp"));
    fs::write(root.join(".gitignore"), "scratch.tmp\n").unwrap();
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "ignore scratch"]);
    semctx_verification_state_native::check_recordable_git_inputs(root)
        .expect("gitignored files must not trigger untracked refusal");

    // A late conversion attribute on file 79 must still fail closed.
    fs::write(root.join(".gitattributes"), "*079.ts ident\n").unwrap();
    git(root, &["add", ".gitattributes"]);
    git(root, &["commit", "-qm", "add conversion attr"]);
    let attr_err =
        semctx_verification_state_native::capture_recordable_git_observation(root).unwrap_err();
    assert!(
        attr_err.to_string().contains("unsupported Git attributes"),
        "{attr_err}"
    );
}
