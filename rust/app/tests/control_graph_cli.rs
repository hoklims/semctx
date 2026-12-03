use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn control_reads_match_indexed_and_refused_bun_envelopes_without_writes() {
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
    let compare = |args: &[&str], code: i32| {
        let before = bytes();
        let expected = reference(args);
        let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .env("PATH", &native_path)
            .env("SEMCTX_LAUNCHER_TEST", "control reads must not call Bun")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(expected.status.code(), Some(code), "{args:?} {expected:?}");
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(actual.stdout, expected.stdout);
        assert_eq!(actual.stderr, expected.stderr);
        assert!(before == bytes(), "control read wrote to the workspace");
        actual.stdout
    };
    let compare_authority = |autonomous: bool| {
        let expected = if autonomous { 0 } else { 3 };
        compare(&["control", "authority"], expected);
        let authority: Value =
            serde_json::from_slice(&compare(&["control", "authority", "--json"], expected))
                .unwrap();
        assert_eq!(authority["executionAuthority"], "none");
        assert_eq!(authority["allowsAutonomousWrite"], autonomous);
        let reviewed: Value = serde_json::from_slice(&compare(
            &["control", "authority", "--altitude=3", "--json"],
            3,
        ))
        .unwrap();
        assert_eq!(reviewed["regime"], "reviewed_plan");
        assert_eq!(reviewed["allowsAutonomousWrite"], false);
        compare(&["control", "authority", "--altitude=6"], 3);
        compare(&["control", "authority", "--altitude=0x9"], 1);
    };
    let coordinate = "repo:mig:001.sql";
    let compare_reports = |graph_status: &str, explanation_status: &str, reason: Option<&str>| {
        compare(&["control", "graph"], 0);
        let graph: Value =
            serde_json::from_slice(&compare(&["control", "graph", "--json"], 0)).unwrap();
        assert_eq!(graph["terminalStatus"], graph_status);
        compare(&["control", "explain-why", coordinate], 0);
        let explanation: Value = serde_json::from_slice(&compare(
            &["control", "explain-why", coordinate, "--json"],
            0,
        ))
        .unwrap();
        assert_eq!(explanation["terminalStatus"], explanation_status);
        if let Some(reason) = reason {
            for report in [&graph, &explanation] {
                assert_eq!(report["freshness"]["reasons"][0], reason);
                assert!(report["payload"].is_null());
            }
        } else {
            assert!(!graph["payload"]["nodes"].as_array().unwrap().is_empty());
            assert_eq!(
                explanation["payload"]["unknownReason"],
                "rationale_not_authored"
            );
            assert_eq!(explanation["payload"]["maxDepth"], 8);
            assert_eq!(explanation["payload"]["maxResults"], 100);
        }
    };
    compare_reports("refused", "refused", Some("REPOSITORY_NOT_INITIALIZED"));
    compare_authority(false);
    compare(&["control", "trace", coordinate, "--json"], 1);
    compare(&["control", "trace", "--max-depth=101", "--json"], 1);
    compare(
        &[
            "control",
            "trace",
            "migration",
            "--direction=back",
            "--json",
        ],
        1,
    );
    compare(
        &["control", "trace", coordinate, "--direction=back", "--to=7"],
        1,
    );
    compare(
        &["control", "trace", coordinate, "--to=7", "--max-depth=101"],
        1,
    );
    compare(
        &[
            "control",
            "trace",
            coordinate,
            "--max-depth=101",
            "--max-results=0",
        ],
        1,
    );
    compare(&["control", "trace", coordinate, "--max-results=1.5"], 1);
    compare(&["control", "explain-why", "--max-depth=101", "--json"], 1);
    compare(
        &[
            "control",
            "explain-why",
            "migration",
            "--max-depth=101",
            "--json",
        ],
        1,
    );
    compare(
        &[
            "control",
            "explain-why",
            coordinate,
            "--max-depth=101",
            "--max-results=0",
            "--json",
        ],
        1,
    );
    compare(
        &[
            "control",
            "explain-why",
            coordinate,
            "--max-results=1.5",
            "--json",
        ],
        1,
    );
    fs::create_dir(&workspace).unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!(
            "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    compare_reports("refused", "refused", Some("REPOSITORY_NOT_INDEXED"));
    compare(&["control", "trace", coordinate], 1);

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
    compare_reports("success", "empty", None);
    compare_authority(true);
    compare(&["control", "trace", coordinate], 0);
    compare(&["control", "trace", coordinate, "--json"], 0);
    let lower: Value = serde_json::from_slice(&compare(
        &[
            "control",
            "trace",
            coordinate,
            "--direction=lower",
            "--max-depth=0",
            "--json",
        ],
        0,
    ))
    .unwrap();
    assert_eq!(lower["targetLevel"], 0);
    assert_eq!(lower["reasonCode"], "MAPPING_MISSING");
    compare(
        &[
            "control",
            "explain-why",
            coordinate,
            "--max-depth=0x9",
            "--max-results=1e2",
            "--json",
        ],
        0,
    );
    let unknown: Value = serde_json::from_slice(&compare(
        &["control", "explain-why", "semantic:missing", "--json"],
        0,
    ))
    .unwrap();
    assert_eq!(unknown["reasonCodes"][0], "COORDINATE_UNKNOWN");

    fs::write(schema, format!("{migration}-- changed after recording\n")).unwrap();
    compare_reports("refused", "refused", Some("SEMANTIC_LIFECYCLE_INVALID"));
    compare(&["control", "trace", coordinate, "--json"], 1);

    git(&["restore", "--", "001.sql"]);
    fs::remove_file(workspace.join("verification-state.json")).unwrap();
    let indexed = reference(&["index", "--json"]);
    assert!(indexed.status.success(), "{indexed:?}");
    git(&["commit", "--allow-empty", "-qm", "advance head only"]);
    compare(&["control", "trace", coordinate, "--json"], 3);

    let setup = reference(&["setup", "--json"]);
    assert!(setup.status.success(), "{setup:?}");
    let goal_file = ".semctx/semantic/goals.sem";
    fs::write(
        root.join(goal_file),
        "goal goal.fixture.rationale\n  statement: Keep account identity\n  appliesAtLevel: 2\n",
    )
    .unwrap();
    git(&[
        "add",
        "-f",
        ".gitignore",
        ".semctx/config.json",
        ".semctx/semantic",
    ]);
    git(&["commit", "-qm", "author the bounded goal"]);
    let indexed = reference(&["index", "--json"]);
    assert!(indexed.status.success(), "{indexed:?}");
    let goal = "semantic:goal.fixture.rationale";
    compare(
        &["control", "trace", goal, "--to=2", "--direction=lower"],
        0,
    );
    let trace: Value =
        serde_json::from_slice(&compare(&["control", "trace", goal, "--to=2", "--json"], 0))
            .unwrap();
    assert_eq!(trace["terminalStatus"], "success");
    assert_eq!(trace["paths"][0]["coordinates"][0], goal);
    #[cfg(unix)]
    {
        let alias = directory.path().join("repository-alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        compare(
            &[
                "control",
                "trace",
                goal,
                "--to=2",
                "--json",
                "--root",
                alias.to_str().unwrap(),
            ],
            0,
        );
    }
}
