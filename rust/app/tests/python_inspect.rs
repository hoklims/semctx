#![cfg(feature = "native-only")]

use semctx_index_write::write_initial_index;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::SystemTime;

const CONFIG: &str = r#"{"version":2,"selectionMode":"globs-v1","languages":{"python":"on"},"include":["**/*.py"],"exclude":[],"docsDirs":[],"migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[]}"#;

fn checked(command: &mut Command) -> io::Result<Output> {
    let output = command.output()?;
    assert!(
        output.status.success(),
        "{command:?} exited {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output)
}

fn isolated_git_environment(command: &mut Command, git_config: &Path) {
    for (name, _) in std::env::vars_os() {
        let uppercase = name.to_string_lossy().to_ascii_uppercase();
        if uppercase == "GIT" || uppercase.starts_with("GIT_") || uppercase.starts_with("GCM_") {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_CONFIG_GLOBAL", git_config)
        .env("GIT_CONFIG_NOSYSTEM", "1");
}

type RepositorySnapshot = BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)>;

fn repository_snapshot(root: &Path) -> io::Result<RepositorySnapshot> {
    let mut snapshot = BTreeMap::new();
    let mut remaining = vec![root.to_path_buf()];
    while let Some(path) = remaining.pop() {
        let metadata = path.symlink_metadata()?;
        let bytes = if metadata.is_dir() {
            for entry in path.read_dir()? {
                remaining.push(entry?.path());
            }
            None
        } else if metadata.is_file() {
            Some(fs::read(&path)?)
        } else {
            return Err(io::Error::other("unexpected repository entry"));
        };
        snapshot.insert(path, (metadata.modified()?, bytes));
    }
    Ok(snapshot)
}

#[test]
fn native_inspect_reads_checkpointed_python_index_without_writing()
-> Result<(), Box<dyn std::error::Error>> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path().join("python-inspect");
    let workspace = root.join(".semctx");
    let git_config = temporary.path().join("gitconfig");
    let empty_path = temporary.path().join("empty-path");
    fs::create_dir(&empty_path)?;
    fs::create_dir_all(&workspace)?;
    fs::create_dir(root.join("src"))?;
    fs::write(&git_config, "")?;
    fs::write(root.join(".gitignore"), ".semctx/\n")?;
    fs::write(workspace.join("config.json"), CONFIG)?;
    fs::write(
        root.join("src/service.py"),
        "def inspect_target(value):\n    return value\n",
    )?;

    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        isolated_git_environment(command.current_dir(&root), &git_config);
        checked(command.args(args))
    };
    git(&["init", "-q", "-b", "main"])?;
    git(&["add", "-f", ".gitignore", "src/service.py"])?;
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "fixture",
    ])?;

    let snapshot = serde_json::from_value(json!({
        "graph": {
            "nodes": [
                {
                    "id": "repo:python-inspect",
                    "kind": "repository",
                    "name": "python-inspect",
                    "filePath": null,
                    "boundedContext": null,
                    "exported": null,
                    "tags": [],
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "mod:src/service.py",
                    "kind": "module",
                    "name": "service.py",
                    "filePath": "src/service.py",
                    "boundedContext": null,
                    "exported": true,
                    "tags": [],
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "sym:function:src/service.py:inspect_target",
                    "kind": "function",
                    "name": "inspect_target",
                    "filePath": "src/service.py",
                    "boundedContext": null,
                    "exported": true,
                    "tags": [],
                    "evidence": [{"filePath": "src/service.py", "sourceKind": "code", "startLine": 1, "endLine": 2}],
                    "metadata": {}
                }
            ],
            "edges": []
        },
        "evidence": [],
        "claims": [],
        "metadata": {}
    }))?;
    write_initial_index(&workspace.join("semctx.db"), &snapshot)?;
    assert!(workspace.join("semctx.db").is_file());
    for name in ["semctx.db-shm", "semctx.db-wal", "semctx.db-journal"] {
        assert!(!workspace.join(name).exists(), "unexpected sidecar {name}");
    }

    for (query, expected_id) in [
        (
            "inspect_target",
            Some("sym:function:src/service.py:inspect_target"),
        ),
        ("nonexistent_python_symbol", None),
    ] {
        let before = repository_snapshot(&root)?;
        let mut candidate = Command::new(env!("CARGO_BIN_EXE_semctx"));
        candidate
            .current_dir(&root)
            .env_clear()
            .env("PATH", &empty_path)
            .args(["inspect", "symbol", query, "--json"])
            .arg("--root")
            .arg(&root);
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            candidate.env("SystemRoot", system_root);
        }
        let observed = checked(&mut candidate)?;
        assert!(observed.stderr.is_empty(), "{observed:?}");
        let report: Value = serde_json::from_slice(&observed.stdout)?;
        let matched = report["matchedNodes"]
            .as_array()
            .ok_or("missing matchedNodes in native output")?;
        assert_eq!(matched.len(), usize::from(expected_id.is_some()));
        if let Some(id) = expected_id {
            assert_eq!(matched[0]["id"], id);
        }
        assert_eq!(repository_snapshot(&root)?, before);
    }
    Ok(())
}
