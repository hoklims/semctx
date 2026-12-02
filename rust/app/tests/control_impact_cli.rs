use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn control_impact_matches_bun_and_preserves_a_real_index() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repository");
    let workspace = root.join(".semctx");
    fs::create_dir_all(&workspace).unwrap();
    let commands = directory.path().join("commands");
    fs::create_dir(&commands).unwrap();
    let stub = if cfg!(windows) { "bun.exe" } else { "bun" };
    fs::copy(
        env!("CARGO_BIN_EXE_launcher-bun-fixture"),
        commands.join(stub),
    )
    .unwrap();
    let outer_path = std::env::var_os("PATH").unwrap();
    let native_path =
        std::env::join_paths(std::iter::once(commands).chain(std::env::split_paths(&outer_path)))
            .unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!(
            "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    let migration = root.join("001.sql");
    fs::write(&migration, "CREATE TABLE account (id integer);\n").unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&root)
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
    let entry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let reference = |args: &[&str]| {
        Command::new("bun")
            .arg(&entry)
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .args(args)
            .output()
            .unwrap()
    };
    let indexed = reference(&["index", "--record", "--json"]);
    assert!(indexed.status.success(), "{indexed:?}");

    let bytes = || {
        fs::read_dir(&workspace)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| entry.file_type().unwrap().is_file())
            .map(|entry| (entry.file_name(), fs::read(entry.path()).unwrap()))
            .collect::<BTreeMap<_, _>>()
    };
    let compare = |args: &[&str], code| {
        let before = bytes();
        let expected = reference(args);
        let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .env("PATH", &native_path)
            .env("NO_COLOR", "1")
            .env("SEMCTX_LAUNCHER_TEST", "control impact must not call Bun")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(expected.status.code(), Some(code), "{args:?} {expected:?}");
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(actual.stdout, expected.stdout, "{args:?}");
        assert_eq!(actual.stderr, expected.stderr, "{args:?}");
        assert!(bytes() == before, "control impact wrote to the workspace");
        actual.stdout
    };
    let known = "repo:mig:001.sql";
    let success: Value =
        serde_json::from_slice(&compare(&["control", "impact", known, "--json"], 0)).unwrap();
    assert_eq!(success["terminalStatus"], "success");
    compare(&["control", "impact", known], 0);
    compare(
        &[
            "control",
            "impact",
            "semantic:missing",
            known,
            known,
            "--json",
        ],
        0,
    );
    compare(
        &["control", "impact", known, "unqualified", "--max-depth=101"],
        1,
    );
    compare(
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
        serde_json::from_slice(&compare(&["control", "impact", known, "--json"], 0)).unwrap();
    assert_eq!(refused["terminalStatus"], "refused");
    assert_eq!(refused["reasonCodes"][0], "INDEX_STALE");
    assert!(refused["payload"].is_null());
}
