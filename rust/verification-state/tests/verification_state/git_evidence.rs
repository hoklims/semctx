use semctx_verification_state_native::{
    capture_clean_git_state, capture_commit_tree_hash, capture_recordable_git_observation,
    reconstruct_clean_parent_git_state,
};
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) -> String {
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
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn fixture(extra_files: &[(&str, &str)]) -> tempfile::TempDir {
    fixture_with_object_format("sha1", extra_files)
}

fn fixture_with_object_format(format: &str, extra_files: &[(&str, &str)]) -> tempfile::TempDir {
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
        serde_json::from_str(include_str!("../fixtures/one.stdin")).unwrap();
    assert_eq!(
        capture_clean_git_state(directory.path()).unwrap(),
        witness["before"]
    );
}

#[test]
fn captures_clean_evidence_without_refreshing_the_git_index() {
    let directory = fixture(&[]);
    let root = directory.path();
    git(root, &["config", "diff.autoRefreshIndex", "true"]);
    let expected = capture_clean_git_state(root).unwrap();
    let file = fs::File::options()
        .write(true)
        .open(root.join("001.sql"))
        .unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(12_345))
        .unwrap();
    drop(file);
    let path = root.join(".git/index");
    let before = fs::read(&path).unwrap();

    assert_eq!(capture_clean_git_state(root).unwrap(), expected);
    assert!(
        fs::read(&path).unwrap() == before,
        "Git index bytes changed"
    );
    assert_eq!(
        capture_recordable_git_observation(root).unwrap(),
        (expected, Vec::new())
    );
    assert!(fs::read(path).unwrap() == before, "Git index bytes changed");
}

#[test]
fn captures_the_bun_reference_for_utf16_path_order() {
    let directory = fixture(&[
        ("\u{10000}.sql", "-- hidden characters\n"),
        ("\u{e000}.sql", "-- unicode SQL\n"),
    ]);
    let witness: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/git-evidence-unicode.stdout")).unwrap();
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

fn crlf_checkout_fixture() -> tempfile::TempDir {
    let directory = fixture(&[]);
    let root = directory.path();
    git(root, &["config", "core.autocrlf", "true"]);
    fs::remove_file(root.join("001.sql")).unwrap();
    git(
        root,
        &["checkout-index", "--index", "--force", "--", "001.sql"],
    );
    assert_eq!(
        fs::read(root.join("001.sql")).unwrap(),
        b"create table initial(id int);\r\n",
    );
    directory
}

#[test]
fn captures_the_bun_reference_for_a_crlf_checkout_of_an_lf_blob() {
    let directory = crlf_checkout_fixture();
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "../fixtures/git-evidence-checkout-crlf.stdout"
    ))
    .unwrap();
    let unchanged: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/one.stdin")).unwrap();
    let observed = capture_clean_git_state(directory.path()).unwrap();
    assert_eq!(observed, expected);
    assert_eq!(
        observed["repositoryStateHash"],
        unchanged["before"]["repositoryStateHash"]
    );
    assert_ne!(
        observed["contentStateHash"],
        unchanged["before"]["contentStateHash"]
    );
    assert_eq!(
        capture_recordable_git_observation(directory.path()).unwrap(),
        (observed, Vec::new())
    );
}

#[test]
fn captures_the_bun_reference_for_a_committed_crlf_blob() {
    let directory = fixture(&[("crlf.sql", "select 1;\r\n")]);
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "../fixtures/git-evidence-committed-crlf.stdout"
    ))
    .unwrap();
    assert_eq!(capture_clean_git_state(directory.path()).unwrap(), expected);
}

#[test]
fn refuses_hidden_crlf_bytes_that_git_would_not_check_out() {
    let directory = fixture(&[]);
    let root = directory.path();
    git(root, &["update-index", "--assume-unchanged", "001.sql"]);
    fs::write(root.join("001.sql"), "create table initial(id int);\r\n").unwrap();
    assert!(capture_clean_git_state(root).is_err());
}

#[test]
fn captures_dirty_lf_with_unchanged_cr_bytes_and_refuses_dirty_cr() {
    let directory = fixture(&[
        (
            ".gitattributes",
            "notes.bat text eol=crlf\nopaque.dat -text\n",
        ),
        ("notes.bat", "echo fixture\n"),
    ]);
    let root = directory.path();
    fs::write(root.join("opaque.dat"), b"\0raw\rpayload").unwrap();
    git(root, &["add", "opaque.dat"]);
    git(root, &["commit", "-qm", "binary"]);
    fs::remove_file(root.join("notes.bat")).unwrap();
    git(
        root,
        &["checkout-index", "--index", "--force", "--", "notes.bat"],
    );
    assert_eq!(
        fs::read(root.join("notes.bat")).unwrap(),
        b"echo fixture\r\n"
    );
    let clean = capture_clean_git_state(root).unwrap();

    fs::write(
        root.join("001.sql"),
        "create table initial(id int, extra text);\n",
    )
    .unwrap();
    let (observed, patch) = capture_recordable_git_observation(root).unwrap();
    assert_eq!(observed["indexStateHash"], clean["indexStateHash"]);
    assert_eq!(observed["headTreeHash"], clean["headTreeHash"]);
    assert_ne!(
        observed["repositoryStateHash"],
        clean["repositoryStateHash"]
    );
    assert_ne!(observed["contentStateHash"], clean["contentStateHash"]);
    let patch = std::str::from_utf8(&patch).unwrap();
    assert!(patch.contains("diff --git a/001.sql b/001.sql"));
    assert!(!patch.contains("notes.bat"));
    assert!(!patch.contains("opaque.dat"));

    fs::write(
        root.join("001.sql"),
        "create table initial(id int, extra text);\r\n",
    )
    .unwrap();
    assert!(
        capture_recordable_git_observation(root)
            .unwrap_err()
            .to_string()
            .contains("dirty inputs with CR bytes")
    );
}

#[test]
fn refuses_dirty_crlf_even_when_conversion_would_accept_the_content() {
    let directory = crlf_checkout_fixture();
    let root = directory.path();
    fs::write(
        root.join("001.sql"),
        "create table initial(id int, extra text);\r\n",
    )
    .unwrap();
    assert!(capture_recordable_git_observation(root).is_err());
}

#[test]
fn refuses_an_active_checkout_filter_without_launching_it() {
    let directory = crlf_checkout_fixture();
    let root = directory.path();
    git(
        root,
        &[
            "config",
            "filter.lfs.smudge",
            "printf reached > filter-ran; cat",
        ],
    );
    fs::write(root.join(".git/info/attributes"), "*.sql filter=lfs\n").unwrap();
    let error = capture_clean_git_state(root).unwrap_err();
    assert!(error.to_string().contains("unsupported Git attributes"));
    assert!(!root.join("filter-ran").exists());
}

#[test]
fn captures_the_named_commit_without_substituting_current_head_or_working_bytes() {
    let directory = fixture(&[]);
    let root = directory.path();
    let first = git(root, &["rev-parse", "HEAD"]);
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/one.stdin")).unwrap();
    fs::write(root.join("001.sql"), "create table later(id int);\n").unwrap();
    git(root, &["add", "--", "001.sql"]);
    git(root, &["commit", "-qm", "later"]);
    fs::write(root.join("001.sql"), "drop table later;\n").unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(
        capture_commit_tree_hash(root, &first).unwrap(),
        expected["before"]["headTreeHash"].as_str().unwrap(),
    );
    assert_ne!(
        capture_commit_tree_hash(root, &first).unwrap(),
        capture_commit_tree_hash(root, &head).unwrap(),
    );
}

#[test]
fn requires_a_full_object_id_matching_the_repository_format_and_commit_type() {
    let directory = fixture_with_object_format("sha256", &[]);
    let root = directory.path();
    let head = git(root, &["rev-parse", "HEAD"]);
    let tree = git(root, &["rev-parse", "HEAD^{tree}"]);
    let expected = capture_clean_git_state(root).unwrap();
    assert_eq!(
        capture_commit_tree_hash(root, &head).unwrap(),
        expected["headTreeHash"].as_str().unwrap(),
    );
    assert!(capture_commit_tree_hash(root, &head[..40]).is_err());
    let error = capture_commit_tree_hash(root, &tree).unwrap_err();
    assert!(error.to_string().contains("object is not a commit"));
    assert!(capture_commit_tree_hash(root, &"f".repeat(64)).is_err());
}

#[test]
fn refuses_commit_tree_observation_with_replacement_refs() {
    let directory = fixture(&[]);
    let root = directory.path();
    let first = git(root, &["rev-parse", "HEAD"]);
    fs::write(root.join("001.sql"), "select 2;\n").unwrap();
    git(root, &["add", "--", "001.sql"]);
    git(root, &["commit", "-qm", "later"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    git(root, &["replace", &first, &head]);
    let error = capture_commit_tree_hash(root, &first).unwrap_err();
    assert!(error.to_string().contains("replacement refs"));
}

#[test]
fn refuses_tree_entry_modes_outside_the_ordinary_blob_scope() {
    let directory = fixture(&[]);
    let root = directory.path();
    let blob = git(root, &["rev-parse", "HEAD:001.sql"]);
    git(
        root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("120000,{blob},link"),
        ],
    );
    git(root, &["commit", "-qm", "include symlink entry"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    assert!(capture_commit_tree_hash(root, &head).is_err());
}

#[test]
fn reconstructs_only_the_raw_single_parent_of_a_git_commit() {
    let directory = fixture(&[]);
    let root = directory.path();
    let expected = capture_clean_git_state(root).unwrap();
    let parent = git(root, &["rev-parse", "HEAD"]);
    fs::write(root.join("001.sql"), "create table child(id int);\n").unwrap();
    git(root, &["commit", "-qam", "child"]);
    let child = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(
        reconstruct_clean_parent_git_state(root, &child, &parent).unwrap(),
        expected
    );
    assert!(reconstruct_clean_parent_git_state(root, &child, &child).is_err());
    let tree = git(root, &["rev-parse", "HEAD^{tree}"]);
    let merge = git(
        root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &parent,
            "-p",
            &child,
            "-m",
            "merge",
        ],
    );
    assert!(reconstruct_clean_parent_git_state(root, &merge, &parent).is_err());
    git(root, &["tag", "-a", "child-tag", "-m", "child"]);
    let tag = git(root, &["rev-parse", "child-tag"]);
    assert!(reconstruct_clean_parent_git_state(root, &tag, &parent).is_err());
}
