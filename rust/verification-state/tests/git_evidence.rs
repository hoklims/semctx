use semctx_verification_state_native::capture_clean_git_state;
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

fn fixture(extra_files: &[(&str, &str)]) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-q", "--object-format=sha1", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
        ("core.excludesFile", ".git/nonexistent-excludes"),
        ("core.attributesFile", ".git/nonexistent-attributes"),
    ] {
        git(root, &["config", key, value]);
    }
    fs::write(root.join("001.sql"), "create table initial(id int);\n").unwrap();
    for (name, content) in extra_files {
        fs::write(root.join(name), content).unwrap();
    }
    git(root, &["add", "-f", "--", "."]);
    git(root, &["commit", "-qm", "fixture"]);
    directory
}

#[test]
fn captures_the_bun_reference_for_a_clean_git_repository() {
    let directory = fixture(&[]);
    let witness: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/one.stdin")).unwrap();
    assert_eq!(
        capture_clean_git_state(directory.path()).unwrap(),
        witness["before"]
    );
}

#[test]
fn captures_the_bun_reference_for_utf16_path_order() {
    let directory = fixture(&[
        ("\u{10000}.sql", "-- hidden characters\n"),
        ("\u{e000}.sql", "-- unicode SQL\n"),
    ]);
    let witness: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/git-evidence-unicode.stdout")).unwrap();
    assert_eq!(capture_clean_git_state(directory.path()).unwrap(), witness);
}

#[test]
fn refuses_hidden_changes_even_when_git_diff_is_empty() {
    let directory = fixture(&[]);
    let root = directory.path();
    git(root, &["update-index", "--assume-unchanged", "001.sql"]);
    fs::write(root.join("001.sql"), "drop table initial;\n").unwrap();
    assert!(capture_clean_git_state(root).is_err());
}

#[test]
fn refuses_untracked_inputs_and_staged_changes() {
    let directory = fixture(&[]);
    let root = directory.path();
    fs::write(root.join("untracked.sql"), "select 1;\n").unwrap();
    assert!(capture_clean_git_state(root).is_err());
    fs::remove_file(root.join("untracked.sql")).unwrap();
    fs::write(root.join("001.sql"), "drop table initial;\n").unwrap();
    git(root, &["add", "--", "001.sql"]);
    assert!(capture_clean_git_state(root).is_err());
}

#[test]
fn refuses_transforming_attributes() {
    let directory = fixture(&[]);
    let root = directory.path();
    fs::write(root.join(".git/info/attributes"), "*.sql filter=unset\n").unwrap();
    assert!(capture_clean_git_state(root).is_err());
}

#[test]
fn allows_configured_filters_that_apply_to_no_tracked_paths() {
    let directory = fixture(&[]);
    let root = directory.path();
    git(
        root,
        &[
            "config",
            "filter.lfs.clean",
            "printf reached > filter-ran; cat",
        ],
    );
    assert!(capture_clean_git_state(root).is_ok());
    assert!(!root.join("filter-ran").exists());
}

#[test]
fn refuses_an_active_filter_without_launching_it() {
    let directory = fixture(&[]);
    let root = directory.path();
    git(
        root,
        &[
            "config",
            "filter.lfs.clean",
            "printf reached > filter-ran; cat",
        ],
    );
    fs::write(root.join(".git/info/attributes"), "*.sql filter=lfs\n").unwrap();
    fs::write(root.join("001.sql"), "drop table initial;\n").unwrap();
    let error = capture_clean_git_state(root).unwrap_err();
    assert!(error.to_string().contains("unsupported Git attributes"));
    assert!(!root.join("filter-ran").exists());
}

#[test]
fn refuses_cr_bytes_even_when_committed() {
    let directory = fixture(&[("crlf.sql", "select 1;\r\n")]);
    assert!(capture_clean_git_state(directory.path()).is_err());
}
