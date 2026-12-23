#![cfg(unix)]

use semctx_index_write::write_initial_index;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn git(root: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(root)
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .output()
        .unwrap()
}

fn repository(parent: &Path) -> PathBuf {
    let root = parent.join("fixture");
    fs::create_dir(&root).unwrap();
    let result = git(&root, &["init", "-q"]);
    assert!(result.status.success(), "{result:?}");
    root
}

fn initialize(current_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(current_dir)
        .env("PATH", "/usr/bin:/bin")
        .arg("init")
        .args(args)
        .output()
        .unwrap()
}

fn assert_pristine(root: &Path) {
    let workspace = root.join(".semctx");
    assert!(workspace.join("context-packs").is_dir());
    assert!(!workspace.join("verification-state.json").exists());
    let empty_snapshot = serde_json::from_value(json!({
        "graph": { "nodes": [], "edges": [] }, "evidence": [], "claims": [], "metadata": {}
    }))
    .unwrap();
    write_initial_index(&workspace.join("semctx.db"), &empty_snapshot).unwrap();
}

#[test]
fn initializes_ordinary_git_without_bun_and_preserves_ignore_intent() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let root = repository(&parent);
    fs::write(
        root.join(".gitignore"),
        "node_modules/\r\n.semctx/\r\n*.sem\r\n!keep.sem\r\n",
    )
    .unwrap();
    fs::create_dir(root.join("migrations")).unwrap();
    fs::create_dir(root.join("__tests__")).unwrap();

    let result = initialize(&parent, &["--root", "fixture", "--json"]);
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty());
    let output: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(output["root"], "fixture");
    assert_eq!(output["initialized"], true);
    assert_eq!(output["alreadyInitialized"], false);
    assert_eq!(
        output["detected"],
        json!({
            "typescript": false, "python": false, "packageJson": false, "docs": false,
            "migrations": true, "tests": true
        })
    );
    let config = fs::read_to_string(root.join(".semctx/config.json")).unwrap();
    let mut rendered_config = output["config"].as_object().unwrap().clone();
    assert_eq!(
        rendered_config.shift_remove("repositoryRoot"),
        Some(json!(root))
    );
    assert_eq!(
        config,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&rendered_config).unwrap()
        )
    );
    assert_pristine(&root);

    for (path, exit) in [
        ("debug.sem", 0),
        ("keep.sem", 1),
        (".semctx/cache/context.json", 0),
        (".semctx/config.json", 1),
        (".semctx/semantic/domain.sem", 1),
    ] {
        let result = git(
            &root,
            &[
                "-c",
                "core.excludesFile=",
                "check-ignore",
                "--no-index",
                "--quiet",
                "--",
                path,
            ],
        );
        assert_eq!(result.status.code(), Some(exit), "{path}: {result:?}");
    }
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        concat!(
            "node_modules/\n*.sem\n!keep.sem\r\n",
            ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n",
        )
    );
}

#[test]
fn refuses_a_linked_workspace_before_initialization() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let root = repository(&parent);
    let outside = parent.join("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, root.join(".semctx")).unwrap();

    let result = initialize(&parent, &["--root", "fixture", "--json"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(
        result.stderr,
        b"ERROR [CONFIG_INVALID] linked .semctx entries are unsupported\n"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!({"path": "fixture/.semctx"})
    );
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    assert!(!root.join(".gitignore").exists());
}

#[test]
fn refuses_a_linked_gitignore_after_writing_the_pristine_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let root = repository(&parent);
    let outside = parent.join("outside");
    fs::write(&outside, "unchanged\n").unwrap();
    symlink(&outside, root.join(".gitignore")).unwrap();

    let result = initialize(&parent, &["--root", "fixture", "--json"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(
        result.stderr,
        b"ERROR [CONFIG_INVALID] a linked .gitignore is unsupported\n"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!({"path": "fixture/.gitignore"})
    );
    assert_pristine(&root);
    assert!(
        fs::symlink_metadata(root.join(".gitignore"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(outside).unwrap(), "unchanged\n");
}

#[test]
fn reinitializing_existing_workspace_is_idempotent_and_preserves_database() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let root = repository(&parent);
    let first = initialize(&parent, &["--root", "fixture", "--json"]);
    assert!(first.status.success(), "{first:?}");
    let first_json: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first_json["alreadyInitialized"], false);

    let db_path = root.join(".semctx/semctx.db");
    let before_db = fs::read(&db_path).unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        r#"{"version":1,"custom":true}"#,
    )
    .unwrap();

    let second = initialize(&parent, &["--root", "fixture", "--json"]);
    assert!(second.status.success(), "{second:?}");
    let second_json: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second_json["alreadyInitialized"], true);
    assert_eq!(fs::read(&db_path).unwrap(), before_db);
    assert!(
        !fs::read_to_string(root.join(".semctx/config.json"))
            .unwrap()
            .contains("\"custom\"")
    );

    fs::remove_file(root.join(".semctx/config.json")).unwrap();
    symlink(
        parent.join("outside-target"),
        root.join(".semctx/config.json"),
    )
    .unwrap();
    let linked = initialize(&parent, &["--root", "fixture", "--json"]);
    assert_eq!(linked.status.code(), Some(1), "{linked:?}");
}
