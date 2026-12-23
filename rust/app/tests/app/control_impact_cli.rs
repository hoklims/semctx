use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::process::Command;

fn path_without_bun() -> OsString {
    let bun_name = format!("bun{}", std::env::consts::EXE_SUFFIX);
    let filtered = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|dir| !dir.join(&bun_name).exists());
    std::env::join_paths(filtered).unwrap()
}

#[test]
fn control_impact_preserves_a_real_index_without_writes() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repository");
    let workspace = root.join(".semctx");
    fs::create_dir_all(&workspace).unwrap();
    let native_path = path_without_bun();
    fs::write(
        workspace.join("config.json"),
        include_str!(
            "../../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    let migration = root.join("001.sql");
    fs::write(&migration, "CREATE TABLE account (id integer);\n").unwrap();
    let git_config = directory.path().join("gitconfig");
    fs::write(&git_config, "").unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["add", "-f", ".gitignore", "001.sql"]);
    git(&["commit", "-qm", "ordinary migration"]);

    let native = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .env("PATH", &native_path)
            .env("NO_COLOR", "1")
            .args(args)
            .output()
            .unwrap()
    };
    let indexed = native(&["index", "--record", "--json"]);
    assert!(indexed.status.success(), "{indexed:?}");

    let bytes = || {
        fs::read_dir(&workspace)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| entry.file_type().unwrap().is_file())
            .map(|entry| (entry.file_name(), fs::read(entry.path()).unwrap()))
            .collect::<BTreeMap<_, _>>()
    };
    let check = |args: &[&str], code: i32| {
        let before = bytes();
        let actual = native(args);
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        if code == 1 {
            assert!(!actual.stderr.is_empty(), "{args:?} expected stderr");
        } else {
            assert!(actual.stderr.is_empty(), "{args:?} {actual:?}");
        }
        assert!(bytes() == before, "control impact wrote to the workspace");
        actual.stdout
    };
    let known = "repo:mig:001.sql";
    let success: Value =
        serde_json::from_slice(&check(&["control", "impact", known, "--json"], 0)).unwrap();
    assert_eq!(success["terminalStatus"], "success");
    assert!(!check(&["control", "impact", known], 0).is_empty());
    let mixed: Value = serde_json::from_slice(&check(
        &[
            "control",
            "impact",
            "semantic:missing",
            known,
            known,
            "--json",
        ],
        0,
    ))
    .unwrap();
    assert_eq!(mixed["terminalStatus"], "budget_exhausted");
    check(
        &["control", "impact", known, "unqualified", "--max-depth=101"],
        1,
    );
    check(
        &[
            "control",
            "impact",
            known,
            "--max-depth=101",
            "--max-results=0",
        ],
        1,
    );

    fs::write(
        migration,
        "CREATE TABLE account (id integer);\n-- changed after recording\n",
    )
    .unwrap();
    let refused: Value =
        serde_json::from_slice(&check(&["control", "impact", known, "--json"], 0)).unwrap();
    assert_eq!(refused["terminalStatus"], "refused");
    assert_eq!(refused["reasonCodes"][0], "INDEX_STALE");
    assert!(refused["payload"].is_null());
}
