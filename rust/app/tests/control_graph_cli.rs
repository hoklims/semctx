use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn control_graph_matches_indexed_and_refused_bun_envelopes_without_writes() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repository");
    fs::create_dir(&root).unwrap();
    let workspace = root.join(".semctx");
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
    let bytes = || {
        fs::read_dir(&workspace).ok().map(|directory| {
            directory
                .map(Result::unwrap)
                .filter(|entry| entry.file_type().unwrap().is_file())
                .map(|entry| (entry.file_name(), fs::read(entry.path()).unwrap()))
                .collect::<BTreeMap<_, _>>()
        })
    };
    let compare = |terminal_status: &str, reason: Option<&str>| {
        let before = bytes();
        for flags in [&[][..], &["--json"][..]] {
            let args = ["control", "graph"]
                .into_iter()
                .chain(flags.iter().copied())
                .collect::<Vec<_>>();
            let expected = reference(&args);
            let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
                .current_dir(&root)
                .env("NO_COLOR", "1")
                .env("PATH", &native_path)
                .env("SEMCTX_LAUNCHER_TEST", "control graph must not call Bun")
                .args(&args)
                .output()
                .unwrap();
            assert!(expected.status.success(), "{args:?} {expected:?}");
            assert!(actual.status.success(), "{args:?} {actual:?}");
            assert_eq!(actual.stdout, expected.stdout);
            assert_eq!(actual.stderr, expected.stderr);
            if !flags.is_empty() {
                let report: Value = serde_json::from_slice(&actual.stdout).unwrap();
                assert_eq!(report["terminalStatus"], terminal_status);
                if let Some(reason) = reason {
                    assert_eq!(report["freshness"]["reasons"][0], reason);
                    assert!(report["payload"].is_null());
                } else {
                    assert!(!report["payload"]["nodes"].as_array().unwrap().is_empty());
                }
            }
            assert!(before == bytes(), "control graph wrote to the workspace");
        }
    };
    compare("refused", Some("REPOSITORY_NOT_INITIALIZED"));
    fs::create_dir(&workspace).unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!(
            "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    compare("refused", Some("REPOSITORY_NOT_INDEXED"));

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
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    let schema = root.join("001.sql");
    let migration = "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n";
    fs::write(&schema, migration).unwrap();
    git(&["add", "-f", ".gitignore", "001.sql"]);
    git(&["commit", "-qm", "fixture"]);
    let indexed = reference(&["index", "--record", "--json"]);
    assert!(indexed.status.success(), "{indexed:?}");
    compare("success", None);

    fs::write(schema, format!("{migration}-- changed after recording\n")).unwrap();
    compare("refused", Some("SEMANTIC_LIFECYCLE_INVALID"));
}
