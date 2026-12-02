#![cfg(windows)]

use semctx_index_write::write_initial_index;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn git_directory() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .find(|directory| directory.join("git.exe").is_file())
        .expect("Git is available on the Windows runner")
}

fn git(root: &Path, args: &[&str]) -> Output {
    Command::new(git_directory().join("git.exe"))
        .current_dir(root)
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

fn initialize(current_dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(current_dir)
        .env("PATH", git_directory())
        .env("NO_COLOR", "1")
        .args(["init", "--root", "fixture", "--json"])
        .output()
        .unwrap()
}

fn junction(link: &Path, target: &Path) {
    let result = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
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
fn initializes_ordinary_windows_git_and_publishes_pristine_sqlite() {
    let temporary = tempfile::tempdir().unwrap();
    let root = repository(temporary.path());
    fs::create_dir(root.join("migrations")).unwrap();
    let initialized = initialize(temporary.path());
    assert!(initialized.status.success(), "{initialized:?}");
    assert!(initialized.stderr.is_empty());
    let output: Value = serde_json::from_slice(&initialized.stdout).unwrap();
    assert_eq!(output["root"], "fixture");
    assert_eq!(output["initialized"], true);
    assert_eq!(output["alreadyInitialized"], false);
    assert_eq!(output["detected"]["migrations"], true);
    let resolve = |value: &str| Path::new(value).canonicalize().unwrap();
    assert_eq!(
        resolve(output["config"]["repositoryRoot"].as_str().unwrap()),
        root.canonicalize().unwrap()
    );
    assert!(
        !output["config"]["repositoryRoot"]
            .as_str()
            .unwrap()
            .starts_with(r"\\?\")
    );
    let config = fs::read_to_string(root.join(".semctx/config.json")).unwrap();
    let mut rendered_config = output["config"].as_object().unwrap().clone();
    rendered_config.shift_remove("repositoryRoot");
    assert_eq!(
        config,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&rendered_config).unwrap()
        )
    );
    assert_pristine(&root);
    for (path, exit) in [
        (".semctx/semctx.db", 0),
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
}

#[test]
fn preserves_the_existing_canonical_gitignore_byte_for_byte() {
    let temporary = tempfile::tempdir().unwrap();
    let root = repository(temporary.path());
    let ignore = root.join(".gitignore");
    let original = concat!(
        "*.log\r\n.semctx/*\r\n!.semctx/semantic/\r\n",
        "!.semctx/semantic/**\r\n!.semctx/config.json\r\n",
    );
    fs::write(&ignore, original).unwrap();
    let initialized = initialize(temporary.path());
    assert!(initialized.status.success(), "{initialized:?}");
    assert_eq!(fs::read_to_string(ignore).unwrap(), original);
    assert_pristine(&root);
}

#[test]
fn refuses_a_workspace_junction_without_writing_through_it() {
    let temporary = tempfile::tempdir().unwrap();
    let root = repository(temporary.path());
    let outside = temporary.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let workspace = root.join(".semctx");
    junction(&workspace, &outside);

    let result = initialize(temporary.path());
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(
        result.stderr,
        b"ERROR [CONFIG_INVALID] linked .semctx entries are unsupported\n"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!({"path": r"fixture\.semctx"})
    );
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    assert!(!root.join(".gitignore").exists());
    fs::remove_dir(&workspace).unwrap();
}

#[test]
fn refuses_to_replace_a_gitignore_junction() {
    let temporary = tempfile::tempdir().unwrap();
    let root = repository(temporary.path());
    let outside = temporary.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let ignore = root.join(".gitignore");
    junction(&ignore, &outside);

    let result = initialize(temporary.path());
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(
        result.stderr,
        b"ERROR [CONFIG_INVALID] a linked .gitignore is unsupported\n"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!({"path": r"fixture\.gitignore"})
    );
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    assert_pristine(&root);
    fs::remove_dir(&ignore).unwrap();
}

#[test]
#[cfg(feature = "native-only")]
fn gitignore_rewrite_outside_preview_scope_leaves_the_repository_untouched() {
    let temporary = tempfile::tempdir().unwrap();
    let root = repository(temporary.path());
    let ignore = root.join(".gitignore");
    fs::write(&ignore, ".semctx/\n").unwrap();
    let result = initialize(temporary.path());
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert_eq!(fs::read_to_string(ignore).unwrap(), ".semctx/\n");
    assert!(!root.join(".semctx").exists());
}
