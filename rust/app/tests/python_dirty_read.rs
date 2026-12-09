#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const CONFIG: &str = r#"{"version":2,"selectionMode":"globs-v1","languages":{"python":"on"},"include":["**/*.py"],"exclude":[],"docsDirs":[],"migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[]}"#;

fn indexer_bin_dir() -> &'static Path {
    static PAYLOAD: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    PAYLOAD
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .unwrap();
            let built = Command::new("bun")
                .current_dir(&repo_root)
                .arg(repo_root.join("scripts/build-typescript-indexer.ts"))
                .arg(dir.path())
                .output()
                .unwrap();
            assert!(
                built.status.success(),
                "build-typescript-indexer.ts failed: {}",
                String::from_utf8_lossy(&built.stderr)
            );
            fs::copy(env!("CARGO_BIN_EXE_semctx"), dir.path().join("semctx")).unwrap();
            dir
        })
        .path()
}

fn workspace_bytes(workspace: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(workspace).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            entries.insert(
                entry.file_name().to_string_lossy().into_owned(),
                fs::read(entry.path()).unwrap(),
            );
        }
    }
    entries
}

#[test]
fn dirty_python_verification_reads_the_exact_rebuilt_index_without_writing_or_bun() {
    let temporary = tempfile::tempdir().unwrap();
    let scratch = temporary.path().canonicalize().unwrap();
    let root = scratch.join("fixture");
    let workspace = root.join(".semctx");
    let source = root.join("service.py");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("config.json"), CONFIG).unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        &source,
        "def edited(value):\n    x = value\n    y = value + 1\n    z = value + 2\n    u = value + 3\n    v = value + 4\n    return x + y + z + u + v\n\ndef neighbor():\n    return 32\n",
    )
    .unwrap();

    let git_binary = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("git"))
        .find(|p| p.is_file())
        .unwrap();
    let git_bin = scratch.join("git-bin");
    fs::create_dir(&git_bin).unwrap();
    std::os::unix::fs::symlink(git_binary.canonicalize().unwrap(), git_bin.join("git")).unwrap();
    let git_config = scratch.join("gitconfig");
    fs::write(&git_config, "").unwrap();
    let bin_dir = indexer_bin_dir();
    let with_indexer_path = std::env::join_paths([bin_dir, git_bin.as_path()]).unwrap();
    let indexer_exe = bin_dir.join("semctx");

    let run = |exe: &Path, args: &[&str], path: &std::ffi::OsStr| -> Output {
        let mut command = Command::new(exe);
        for (name, _) in std::env::vars_os() {
            let key = name.to_string_lossy().to_ascii_uppercase();
            if key == "GIT" || key.starts_with("GIT_") || key.starts_with("GCM_") {
                command.env_remove(&name);
            }
        }
        command
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("NO_COLOR", "1")
            .env("PATH", path)
            .args(args)
            .output()
            .unwrap()
    };
    let git = |args: &[&str]| {
        let out = run(&git_bin.join("git"), args, git_bin.as_os_str());
        assert!(out.status.success(), "{args:?} {out:?}");
    };
    let native = |args: &[&str]| {
        run(
            Path::new(env!("CARGO_BIN_EXE_semctx")),
            args,
            git_bin.as_os_str(),
        )
    };

    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["add", "-f", ".gitignore", "service.py"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "fixture",
    ]);
    let init_idx = native(&["index", "--record", "--json"]);
    assert!(init_idx.status.success(), "{init_idx:?}");

    let postimage =
        "def edited(value):\n    return 5 * value + 10\n\ndef neighbor():\n    return 32\n";
    fs::write(&source, postimage).unwrap();
    let refuses_unverified_index = || {
        let before = workspace_bytes(&workspace);
        let refused = native(&["verify", "diff", "--json"]);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert_eq!(workspace_bytes(&workspace), before);
    };

    refuses_unverified_index();
    let plain_idx = run(&indexer_exe, &["index", "--json"], &with_indexer_path);
    assert!(plain_idx.status.success(), "{plain_idx:?}");
    refuses_unverified_index();
    let rec_idx = native(&["index", "--record", "--json"]);
    assert!(rec_idx.status.success(), "{rec_idx:?}");

    for (options, exit) in [
        (&["--json"][..], 0),
        (&[][..], 0),
        (&["--strict"][..], 3),
        (&["--format", "github"][..], 0),
    ] {
        let mut args = vec!["verify", "diff"];
        args.extend_from_slice(options);
        let before = workspace_bytes(&workspace);
        let git_index = fs::read(root.join(".git/index")).unwrap();
        let out = native(&args);
        assert_eq!(out.status.code(), Some(exit), "{args:?} {out:?}");
        assert_eq!(workspace_bytes(&workspace), before);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), git_index);
        assert_eq!(fs::read_to_string(&source).unwrap(), postimage);
    }

    let exact_out = native(&["verify", "diff", "--json"]);
    assert!(exact_out.status.success(), "{exact_out:?}");
    let exact: Value = serde_json::from_slice(&exact_out.stdout).unwrap();
    assert_eq!(exact["verdict"], "WARN");
    let changed_names: Vec<_> = exact["changedSymbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert_eq!(changed_names, vec!["edited", "neighbor"]);

    let before = workspace_bytes(&workspace);
    let refused = native(&["verify", "diff", "--staged", "--record", "--json"]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert_eq!(workspace_bytes(&workspace), before);
    let _ = json!(null);
}
