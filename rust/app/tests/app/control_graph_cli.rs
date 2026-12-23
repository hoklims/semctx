use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

fn native_bin_dir() -> &'static Path {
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
            fs::copy(
                env!("CARGO_BIN_EXE_semctx"),
                dir.path()
                    .join(format!("semctx{}", std::env::consts::EXE_SUFFIX)),
            )
            .unwrap();
            dir
        })
        .path()
}

fn path_without_bun(bin_dir: &Path) -> OsString {
    let bun_name = format!("bun{}", std::env::consts::EXE_SUFFIX);
    let filtered = std::iter::once(bin_dir.to_path_buf()).chain(
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .filter(|dir| !dir.join(&bun_name).exists()),
    );
    std::env::join_paths(filtered).unwrap()
}

#[test]
fn control_reads_preserve_indexed_and_refused_envelopes_without_writes() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repository");
    fs::create_dir(&root).unwrap();
    let workspace = root.join(".semctx");
    let bin_dir = native_bin_dir();
    let native_exe = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    let native_path = path_without_bun(bin_dir);

    let bytes = || {
        fs::read_dir(&workspace).ok().map(|directory| {
            directory
                .map(Result::unwrap)
                .filter(|entry| entry.file_type().unwrap().is_file())
                .map(|entry| (entry.file_name(), fs::read(entry.path()).unwrap()))
                .collect::<BTreeMap<_, _>>()
        })
    };
    let run_native = |args: &[&str]| {
        Command::new(&native_exe)
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .env("PATH", &native_path)
            .args(args)
            .output()
            .unwrap()
    };
    let check = |args: &[&str], code: i32| {
        let before = bytes();
        let actual = run_native(args);
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        if code == 1 {
            assert!(!actual.stderr.is_empty(), "{args:?} expected stderr");
        } else if code == 0 {
            assert!(actual.stderr.is_empty(), "{args:?} {actual:?}");
        }
        assert!(before == bytes(), "control read wrote to the workspace");
        actual.stdout
    };
    let check_authority = |autonomous: bool| {
        let expected = if autonomous { 0 } else { 3 };
        let text = check(&["control", "authority"], expected);
        assert!(!text.is_empty());
        let authority: Value =
            serde_json::from_slice(&check(&["control", "authority", "--json"], expected)).unwrap();
        assert_eq!(authority["executionAuthority"], "none");
        assert_eq!(authority["allowsAutonomousWrite"], autonomous);
        let reviewed: Value = serde_json::from_slice(&check(
            &["control", "authority", "--altitude=3", "--json"],
            3,
        ))
        .unwrap();
        assert_eq!(reviewed["regime"], "reviewed_plan");
        assert_eq!(reviewed["allowsAutonomousWrite"], false);
        check(&["control", "authority", "--altitude=6"], 3);
        check(&["control", "authority", "--altitude=0x9"], 1);
    };
    let coordinate = "repo:mig:001.sql";
    let check_reports = |graph_status: &str, explanation_status: &str, reason: Option<&str>| {
        let graph_text = String::from_utf8(check(&["control", "graph"], 0)).unwrap();
        let graph_text = graph_text.trim();
        assert!(!graph_text.is_empty());
        let graph: Value =
            serde_json::from_slice(&check(&["control", "graph", "--json"], 0)).unwrap();
        assert_eq!(graph["terminalStatus"], graph_status);
        assert!(!check(&["control", "explain-why", coordinate], 0).is_empty());
        let explanation: Value =
            serde_json::from_slice(&check(&["control", "explain-why", coordinate, "--json"], 0))
                .unwrap();
        assert_eq!(explanation["terminalStatus"], explanation_status);
        if let Some(reason) = reason {
            assert!(
                graph_text.starts_with("refused:")
                    && graph_text.contains(reason)
                    && !graph_text.contains("0 coordinate(s)"),
                "expected explicit refusal in control graph text output, got: {graph_text:?}"
            );
            for report in [&graph, &explanation] {
                assert_eq!(report["freshness"]["reasons"][0], reason);
                assert!(report["payload"].is_null());
            }
        } else {
            assert!(
                graph_text.ends_with(" coordinate(s)") && !graph_text.starts_with("refused:"),
                "expected coordinate count in control graph text output, got: {graph_text:?}"
            );
            assert!(!graph["payload"]["nodes"].as_array().unwrap().is_empty());
            assert_eq!(
                explanation["payload"]["unknownReason"],
                "rationale_not_authored"
            );
            assert_eq!(explanation["payload"]["maxDepth"], 8);
            assert_eq!(explanation["payload"]["maxResults"], 100);
        }
    };

    check_reports("refused", "refused", Some("REPOSITORY_NOT_INITIALIZED"));
    check_authority(false);
    check(&["control", "trace", coordinate, "--json"], 1);
    check(&["control", "trace", "--max-depth=101", "--json"], 1);
    check(
        &[
            "control",
            "trace",
            "migration",
            "--direction=back",
            "--json",
        ],
        1,
    );
    check(
        &["control", "trace", coordinate, "--direction=back", "--to=7"],
        1,
    );
    check(
        &["control", "trace", coordinate, "--to=7", "--max-depth=101"],
        1,
    );
    check(
        &[
            "control",
            "trace",
            coordinate,
            "--max-depth=101",
            "--max-results=0",
        ],
        1,
    );
    check(&["control", "trace", coordinate, "--max-results=1.5"], 1);
    check(&["control", "explain-why", "--max-depth=101", "--json"], 1);
    check(
        &[
            "control",
            "explain-why",
            "migration",
            "--max-depth=101",
            "--json",
        ],
        1,
    );
    check(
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
    check(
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
            "../../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    check_reports("refused", "refused", Some("REPOSITORY_NOT_INDEXED"));
    check(&["control", "trace", coordinate], 1);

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
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    let schema = root.join("001.sql");
    let migration = "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n";
    fs::write(&schema, migration).unwrap();
    git(&["add", "-f", ".gitignore", "001.sql"]);
    git(&["commit", "-qm", "fixture"]);
    let indexed = run_native(&["index", "--record", "--json"]);
    assert!(indexed.status.success(), "{indexed:?}");
    check_reports("success", "empty", None);
    check_authority(true);
    assert!(!check(&["control", "trace", coordinate], 0).is_empty());
    let traced: Value =
        serde_json::from_slice(&check(&["control", "trace", coordinate, "--json"], 0)).unwrap();
    assert_eq!(traced["terminalStatus"], "empty");
    let lower: Value = serde_json::from_slice(&check(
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
    check(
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
    let unknown: Value = serde_json::from_slice(&check(
        &["control", "explain-why", "semantic:missing", "--json"],
        0,
    ))
    .unwrap();
    assert_eq!(unknown["reasonCodes"][0], "COORDINATE_UNKNOWN");

    fs::write(schema, format!("{migration}-- changed after recording\n")).unwrap();
    check_reports("refused", "refused", Some("SEMANTIC_LIFECYCLE_INVALID"));
    check(&["control", "trace", coordinate, "--json"], 1);

    git(&["restore", "--", "001.sql"]);
    fs::remove_file(workspace.join("verification-state.json")).unwrap();
    let indexed = run_native(&["index", "--json"]);
    assert!(indexed.status.success(), "{indexed:?}");
    git(&["commit", "--allow-empty", "-qm", "advance head only"]);
    check(&["control", "trace", coordinate, "--json"], 3);

    let setup = run_native(&["setup", "--json"]);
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
    let indexed = run_native(&["index", "--json"]);
    assert!(indexed.status.success(), "{indexed:?}");
    let goal = "semantic:goal.fixture.rationale";
    check(
        &["control", "trace", goal, "--to=2", "--direction=lower"],
        0,
    );
    let trace: Value =
        serde_json::from_slice(&check(&["control", "trace", goal, "--to=2", "--json"], 0)).unwrap();
    assert_eq!(trace["terminalStatus"], "success");
    assert_eq!(trace["paths"][0]["coordinates"][0], goal);
    #[cfg(unix)]
    {
        let alias = directory.path().join("repository-alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let aliased: Value = serde_json::from_slice(&check(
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
        ))
        .unwrap();
        assert_eq!(aliased["terminalStatus"], "success");
    }
    let _ = Path::new(".");
}
