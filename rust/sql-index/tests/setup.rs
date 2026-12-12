use semctx_sql_index::{capture, capture_for_setup, prepare_index, prepare_setup_index};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

const POLICY: &str = include_str!("../../../packages/core/src/config-defaults-v1.json");
const SCAFFOLD: &str = include_str!("../../../packages/semantic-engine/src/scaffold-files.json");
const GENERATED_IGNORE: &str =
    ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n";
const CAPTURED_AT: &str = "2026-01-02T03:04:05.678Z";

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

fn fixture(root: &Path, document: &str) {
    git(root, &["init", "-q"]);
    git(root, &["config", "core.autocrlf", "false"]);
    fs::write(root.join(".git/fixture-excludes"), "").unwrap();
    git(
        root,
        &["config", "core.excludesFile", ".git/fixture-excludes"],
    );
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root.join("schema.sql"),
        "CREATE TABLE account (id integer);\n",
    )
    .unwrap();
    fs::write(root.join("README.md"), document).unwrap();
    git(
        root,
        &["add", "-f", ".gitignore", "schema.sql", "README.md"],
    );
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "setup fixture",
        ],
    );
}

#[test]
fn setup_publication_accepts_only_generated_setup_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root, "# Accounts\n");
    let before = capture_for_setup(root, Some(POLICY)).unwrap();
    assert_eq!(before["files"].as_array().unwrap().len(), 2);
    assert!(!root.join(".semctx").exists());
    assert!(prepare_setup_index(root, &before, CAPTURED_AT, "fixture").is_err());

    for directory in [
        ".semctx/context-packs",
        ".semctx/working",
        ".semctx/semantic/changes",
    ] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    fs::write(root.join(".semctx/config.json"), POLICY).unwrap();
    fs::write(root.join(".gitignore"), GENERATED_IGNORE).unwrap();
    let templates: BTreeMap<String, String> = serde_json::from_str(SCAFFOLD).unwrap();
    for (name, content) in templates {
        fs::write(root.join(".semctx/semantic").join(name), content).unwrap();
    }

    let after = capture_for_setup(root, None).unwrap();
    for coordinate in [
        "config",
        "files",
        "candidates",
        "producer",
        "dialectVersion",
        "repositoryIdentity",
    ] {
        assert_eq!(after[coordinate], before[coordinate], "{coordinate}");
    }
    assert!(capture(root).is_err());
    assert!(prepare_index(root, &after, CAPTURED_AT, "fixture").is_err());
    let prepared = prepare_setup_index(root, &after, CAPTURED_AT, "fixture").unwrap();
    assert_eq!(prepared.rows["graph"]["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(prepared.rows["graph"]["edges"].as_array().unwrap().len(), 2);
    assert_eq!(prepared.metadata["indexed_at"], CAPTURED_AT);
    assert!(
        prepared.seal["workingDiffHash"]
            .as_str()
            .is_some_and(|digest| digest.starts_with("sha256:") && digest.len() == 71)
    );

    fs::write(
        root.join(".semctx/semantic/goals.sem"),
        "# altered generated scaffold\n",
    )
    .unwrap();
    assert!(capture_for_setup(root, None).is_err());
    assert!(prepare_setup_index(root, &after, CAPTURED_AT, "fixture").is_err());
}

#[test]
fn setup_preflights_unsupported_facts_and_dirty_git_before_workspace_creation() {
    let authored = tempfile::tempdir().unwrap();
    fixture(
        authored.path(),
        "---\ncapabilities: [accounting]\n---\n# Accounts\n",
    );
    let error = capture_for_setup(authored.path(), Some(POLICY)).unwrap_err();
    assert_eq!(error.to_string(), "unsupported SQL or Markdown files");
    assert!(!authored.path().join(".semctx").exists());

    let dirty = tempfile::tempdir().unwrap();
    fixture(dirty.path(), "# Accounts\n");
    fs::write(
        dirty.path().join("schema.sql"),
        "CREATE TABLE changed (id integer);\n",
    )
    .unwrap();
    let error = capture_for_setup(dirty.path(), Some(POLICY)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "setup requires a clean initial Git worktree"
    );
    assert!(!dirty.path().join(".semctx").exists());

    let policy = serde_json::from_str::<serde_json::Value>(POLICY).unwrap();
    let mut custom = policy;
    custom["semanticProvider"] = serde_json::json!("cocoindex");
    let error = capture_for_setup(dirty.path(), Some(&custom.to_string())).unwrap_err();
    assert_eq!(
        error.to_string(),
        "setup requires the default configuration"
    );
}

#[test]
fn ordinary_index_prepares_docs_without_migrations() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root, "---\ntype: guide\nstatus: active\n---\n# Accounts\n");
    fs::remove_file(root.join("schema.sql")).unwrap();
    git(root, &["add", "-u", "--", "schema.sql"]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "docs only",
        ],
    );
    assert_eq!(
        capture_for_setup(root, Some(POLICY))
            .unwrap_err()
            .to_string(),
        "expected at least one migration"
    );

    fs::create_dir(root.join(".semctx")).unwrap();
    fs::write(root.join(".semctx/config.json"), POLICY).unwrap();
    let captured = capture(root).unwrap();
    let prepared = prepare_index(root, &captured, CAPTURED_AT, "fixture").unwrap();
    let nodes = prepared.rows["graph"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[0]["id"], "doc:README.md");
    assert_eq!(nodes[0]["metadata"]["status"], "active");
    assert_eq!(prepared.rows["claims"], serde_json::json!([]));
    assert!(!root.join(".semctx/verification-state.json").exists());

    fs::write(root.join("README.md"), "# Edited without commit\n").unwrap();
    let edited = capture(root).unwrap();
    let prepared = prepare_index(root, &edited, CAPTURED_AT, "fixture").unwrap();
    assert_eq!(
        prepared.rows["graph"]["nodes"][0]["name"],
        "Edited without commit"
    );
    assert!(!root.join(".semctx/verification-state.json").exists());
}
