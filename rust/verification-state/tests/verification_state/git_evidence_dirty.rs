use semctx_verification_state_native::{
    capture_clean_git_state, capture_dirty_git_observation, capture_dirty_git_state,
    capture_recordable_git_observation,
};
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join(".git/nonexistent-config"))
        .env("GIT_AUTHOR_DATE", "2026-03-19T13:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-03-19T13:00:00Z")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

fn fixture() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-q", "--object-format=sha1", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("core.autocrlf", "false"),
        ("core.excludesFile", ".git/nonexistent-excludes"),
        ("core.attributesFile", ".git/nonexistent-attributes"),
        ("core.abbrev", "7"),
        ("diff.algorithm", "myers"),
        ("diff.renames", "false"),
        ("commit.gpgsign", "false"),
    ] {
        git(root, &["config", key, value]);
    }
    fs::write(root.join("001.sql"), "create table initial(id int);\n").unwrap();
    fs::write(root.join("002.sql"), "create table spare(id int);\n").unwrap();
    git(root, &["add", "-f", "--", "."]);
    git(root, &["commit", "-qm", "fixture"]);
    fs::write(
        root.join("001.sql"),
        "create table initial(id int, extra text);\n",
    )
    .unwrap();
    directory
}

#[test]
fn captures_the_bun_reference_for_an_unstaged_tracked_edit() {
    let directory = fixture();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/git-evidence-dirty.stdout")).unwrap();
    assert!(capture_clean_git_state(directory.path()).is_err());
    let unchanged = fs::File::options()
        .write(true)
        .open(directory.path().join("002.sql"))
        .unwrap();
    unchanged
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(12_345))
        .unwrap();
    drop(unchanged);
    let index = directory.path().join(".git/index");
    let prior_index = fs::read(&index).unwrap();
    let (state, analyzed_diff) = capture_dirty_git_observation(directory.path()).unwrap();
    assert!(
        fs::read(&index).unwrap() == prior_index,
        "unstaged observation refreshed the Git index"
    );
    assert_eq!(state, expected);
    assert_eq!(
        analyzed_diff,
        include_bytes!("../fixtures/git-evidence-dirty.patch")
    );
    assert_eq!(
        capture_recordable_git_observation(directory.path()).unwrap(),
        (state, analyzed_diff)
    );
}

#[test]
fn visible_dirty_edit_does_not_authorize_a_second_hidden_edit() {
    let directory = fixture();
    let root = directory.path();
    git(root, &["update-index", "--assume-unchanged", "002.sql"]);
    fs::write(root.join("002.sql"), "drop table spare;\n").unwrap();
    let index = root.join(".git/index");
    let prior = fs::read(&index).unwrap();
    let rejected = capture_dirty_git_state(root).unwrap_err();
    assert!(rejected.to_string().contains("tracked content differs"));
    assert_eq!(fs::read(index).unwrap(), prior);
}

#[test]
fn refuses_a_staged_edit_a_missing_file_and_untracked_input() {
    let directory = fixture();
    let root = directory.path();
    fs::write(root.join("extra.sql"), "select 1;\n").unwrap();
    assert!(capture_dirty_git_state(root).is_err());
    fs::remove_file(root.join("extra.sql")).unwrap();
    fs::remove_file(root.join("002.sql")).unwrap();
    assert!(capture_dirty_git_state(root).is_err());
    git(root, &["restore", "--", "002.sql"]);
    git(root, &["add", "--", "001.sql"]);
    assert!(capture_dirty_git_state(root).is_err());
}

#[test]
fn refuses_when_there_is_no_worktree_change() {
    let directory = fixture();
    git(directory.path(), &["restore", "--", "001.sql"]);
    assert!(capture_dirty_git_state(directory.path()).is_err());
    let (state, patch) = capture_recordable_git_observation(directory.path()).unwrap();
    assert_eq!(state, capture_clean_git_state(directory.path()).unwrap());
    assert!(patch.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn dirty_capture_refuses_a_tracked_non_utf8_path_without_refreshing_the_index() {
    use std::os::unix::ffi::OsStringExt as _;

    let directory = fixture();
    let root = directory.path();
    let invalid = root.join(std::ffi::OsString::from_vec(b"invalid-\xff.sql".to_vec()));
    fs::write(&invalid, "select 1;\n").unwrap();
    git(root, &["add", "-f", "--", "."]);
    git(root, &["commit", "-qm", "opaque fixture"]);
    fs::write(root.join("001.sql"), "select 2;\n").unwrap();
    let index = root.join(".git/index");
    let before = fs::read(&index).unwrap();
    let refused = capture_dirty_git_observation(root).unwrap_err();
    assert!(refused.to_string().contains("utf-8"), "{refused}");
    assert_eq!(fs::read(index).unwrap(), before);
}
