#![cfg(unix)]

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

fn git(root: &Path, args: &[&str]) {
    git_text(root, args);
}

fn git_text(root: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .expect("Git is available");
    assert!(result.status.success(), "{result:?}");
    String::from_utf8(result.stdout).unwrap()
}

fn cli(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .output()
        .expect("native CLI starts")
}

fn run(root: &Path) -> std::process::Output {
    cli(root, &["index", "--record", "--json"])
}

#[test]
fn records_first_sql_baseline_and_refuses_hidden_worktree_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join(".semctx")).unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        include_str!(
            "../../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root.join("schema.sql"),
        "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
    )
    .unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["add", ".gitignore", "schema.sql"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit",
            "-qm",
            "schema",
        ],
    );
    git(&root, &["update-index", "--assume-unchanged", "schema.sql"]);
    fs::write(
        root.join("schema.sql"),
        "CREATE TABLE hidden (id integer);\n",
    )
    .unwrap();
    let refused = run(&root);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(!root.join(".semctx/semctx.db").exists());
    assert!(!root.join(".semctx/verification-state.json").exists());

    fs::write(
        root.join("schema.sql"),
        "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
    )
    .unwrap();
    git(
        &root,
        &["update-index", "--no-assume-unchanged", "schema.sql"],
    );
    let output = run(&root);
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verification"]["recorded"], true);
    assert_eq!(report["verification"]["report"]["verdict"], "PASS");
    assert_eq!(
        report["verification"]["report"]["unknowns"],
        serde_json::json!(["No changes detected in the diff."])
    );
    let state: Value =
        serde_json::from_slice(&fs::read(root.join(".semctx/verification-state.json")).unwrap())
            .unwrap();
    assert_eq!(state["version"], 3);
    assert_eq!(
        state["verdict"],
        report["verification"]["report"]["verdict"]
    );
    assert_eq!(
        state["headCommit"],
        report["freshnessSeal"]["indexedHeadCommit"]
    );
    assert!(root.join(".semctx/semctx.db").is_file());
}

#[test]
fn indexes_and_records_ordinary_docs_and_refuses_authored_transitions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!("../../../../packages/core/src/config-defaults-v1.json"),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    let readme = "# Accounts 🐙\n";
    let guide = "---\ntype: guide\nstatus: active\n---\n# Usage\n<Badge />\n";
    fs::write(root.join("README.md"), readme).unwrap();
    fs::write(root.join("docs/guide.mdx"), guide).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(
        &root,
        &["add", "-f", ".gitignore", "README.md", "docs/guide.mdx"],
    );
    let commit = |message| {
        git(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-qm",
                message,
            ],
        )
    };
    commit("ordinary documents");
    let ordinary_tree = git_text(&root, &["rev-parse", "HEAD^{tree}"]);

    let database = workspace.join("semctx.db");
    let state = workspace.join("verification-state.json");
    let plain = cli(&root, &["index", "--json"]);
    assert!(plain.status.success(), "{plain:?}");
    let payload: Value = serde_json::from_slice(&plain.stdout).unwrap();
    assert_eq!(payload["nodeKinds"]["document"], 2);
    assert_eq!(payload["claims"], 0);
    assert!(!state.exists());
    let recorded = run(&root);
    assert!(recorded.status.success(), "{recorded:?}");
    let payload: Value = serde_json::from_slice(&recorded.stdout).unwrap();
    assert_eq!(payload["verification"]["recorded"], true);
    assert_eq!(payload["verification"]["report"]["verdict"], "PASS");
    assert_eq!(
        payload["verification"]["report"]["changedFiles"],
        serde_json::json!([])
    );
    let before = fs::read(&database).unwrap();
    let before_state = fs::read(&state).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;

        let config_file = workspace.join("config.json");
        let original_config = fs::read(&config_file).unwrap();
        let mut config: Value = serde_json::from_slice(&original_config).unwrap();
        config["docsDirs"] = serde_json::json!(["changed-during-final-check"]);
        let changed_config = serde_json::to_vec(&config).unwrap();
        let shim = workspace.join("git-shim");
        fs::create_dir(&shim).unwrap();
        fs::write(shim.join("config.json"), &changed_config).unwrap();
        let binary = shim.join("git");
        fs::write(
            &binary,
            r#"#!/bin/sh
set -eu
for arg in "$@"; do
    if [ "$arg" = refs/replace/ ]; then
        marker=.semctx/git-shim/probes
        count=0
        if [ -f "$marker" ]; then read -r count < "$marker"; fi
        count=$((count + 1))
        printf '%s\n' "$count" > "$marker"
        if [ "$count" = 24 ]; then
            cp .semctx/git-shim/config.json .semctx/config.json
        fi
    fi
done
exec "$SEMCTX_FIXTURE_GIT" "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(binary, fs::Permissions::from_mode(0o755)).unwrap();
        let git_path = std::env::var_os("PATH").unwrap();
        let real_git = std::env::split_paths(&git_path)
            .map(|dir| dir.join("git"))
            .find(|candidate| candidate.is_file())
            .unwrap();
        let shim_path = std::env::join_paths([shim, "/usr/bin".into(), "/bin".into()]).unwrap();

        fs::write(root.join("README.md"), "# Edited without commit\n").unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .env("SEMCTX_FIXTURE_GIT", real_git)
            .env("PATH", shim_path)
            .args(["index", "--record", "--json"])
            .output()
            .unwrap();
        let observed_config = fs::read(&config_file).unwrap();
        if observed_config == changed_config {
            assert!(!output.status.success(), "{output:?}");
            assert_eq!(fs::read(&state).unwrap(), before_state);
        } else {
            assert!(output.status.success(), "{output:?}");
            assert_eq!(observed_config, original_config);
        }

        fs::write(&database, &before).unwrap();
        fs::write(&state, &before_state).unwrap();
        fs::write(&config_file, &original_config).unwrap();
        fs::write(root.join("README.md"), readme).unwrap();
    }
    let assert_record_refused = || {
        let refused = cli(&root, &["index", "--record", "--json"]);
        assert!(!refused.status.success(), "{refused:?}");
        if cfg!(feature = "native-only") {
            assert_eq!(refused.status.code(), Some(1), "{refused:?}");
            assert!(
                String::from_utf8_lossy(&refused.stderr).contains("INVALID_TASK_INPUT"),
                "{refused:?}"
            );
        }
        assert!(refused.stdout.is_empty());
        assert_eq!(fs::read(&database).unwrap(), before);
        assert_eq!(fs::read(&state).unwrap(), before_state);
    };
    for (path, original) in [("README.md", readme), ("docs/guide.mdx", guide)] {
        fs::write(root.join(path), "# Edited without commit\n").unwrap();
        git(&root, &["add", "--", path]);
        assert_record_refused();
        git(&root, &["restore", "--staged", "--", path]);
        let plain = cli(&root, &["index", "--json"]);
        assert!(plain.status.success(), "{plain:?}");
        assert_eq!(fs::read(&state).unwrap(), before_state);
        let recorded = run(&root);
        assert!(recorded.status.success(), "{recorded:?}");
        let payload: Value = serde_json::from_slice(&recorded.stdout).unwrap();
        assert_eq!(payload["verification"]["report"]["verdict"], "PASS");
        assert_eq!(
            payload["verification"]["report"]["changedFiles"],
            serde_json::json!([path])
        );
        assert_ne!(fs::read(&state).unwrap(), before_state);
        fs::write(&database, &before).unwrap();
        fs::write(&state, &before_state).unwrap();
        fs::write(root.join(path), original).unwrap();
    }
    fs::write(
        root.join("README.md"),
        "---\ncontradicts: [docs/guide.mdx#proof]\n---\n# Anchor intent\n",
    )
    .unwrap();
    assert_record_refused();
    git(&root, &["add", "-f", "README.md"]);
    commit("authored anchor");
    assert_record_refused();
    fs::write(root.join("README.md"), readme).unwrap();
    assert_record_refused();

    let authored_head = git_text(&root, &["rev-parse", "HEAD"]);
    let replacement = git_text(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit-tree",
            ordinary_tree.trim(),
            "-m",
            "ordinary replacement",
        ],
    );
    git(
        &root,
        &["replace", authored_head.trim(), replacement.trim()],
    );
    git(&root, &["read-tree", "HEAD"]);
    assert_eq!(git_text(&root, &["show", "HEAD:README.md"]), readme);
    assert!(
        git_text(&root, &["--no-replace-objects", "show", "HEAD:README.md"])
            .contains("contradicts: [docs/guide.mdx#proof]")
    );
    fs::write(
        root.join("README.md"),
        "# Edited ordinary-looking document\n",
    )
    .unwrap();
    assert_record_refused();
}

#[cfg(feature = "native-only")]
#[test]
fn indexes_authored_document_relations_without_recording_or_overwriting_conflicts() {
    let temporary = tempfile::tempdir().unwrap();
    let parent = temporary.path().canonicalize().unwrap();
    let root = parent.join("repo");
    fs::create_dir(&root).unwrap();
    let alias = parent.join("alias");
    std::os::unix::fs::symlink(&parent, &alias).unwrap();
    let alias_root = alias.join("repo");
    assert_ne!(alias_root, root);
    assert_eq!(alias_root.canonicalize().unwrap(), root);
    fs::create_dir(root.join(".semctx")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        include_str!("../../../../packages/core/src/config-defaults-v1.json"),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root.join("docs/source.mdx"),
        "---\ncapabilities: [Payment Flow]\ncontradicts: [docs/target.md, docs/target.md#balance]\n---\n# Source\n",
    )
    .unwrap();
    fs::write(root.join("docs/target.md"), "# Target\n\n## Balance\n").unwrap();
    fs::write(
        root.join("migrations/001_ledger.sql"),
        "create table ledger (amount integer);\n-- @constraint stored-amount: Keep amounts integral\n",
    )
    .unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    let commit = |message| {
        git(&root, &["add", "-f", ".gitignore", "docs", "migrations"]);
        git(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-qm",
                message,
            ],
        );
    };
    commit("authored documents");

    let outcome = cli(
        &root,
        &["index", "--root", alias_root.to_str().unwrap(), "--json"],
    );
    assert!(outcome.status.success(), "{outcome:?}");
    let payload: Value = serde_json::from_slice(&outcome.stdout).unwrap();
    assert_eq!(
        payload["freshnessSeal"]["repositoryRoot"],
        root.to_str().unwrap()
    );
    assert_eq!(
        payload["claimKinds"],
        serde_json::json!({"assumption":1,"capability":1,"invariant":1})
    );
    assert_eq!(
        payload["unresolvedReferences"][0]["missing"],
        "doc:docs/target.md#balance"
    );
    let database = root.join(".semctx/semctx.db");
    let prior = fs::read(&database).unwrap();
    let verification = root.join(".semctx/verification-state.json");
    assert!(!verification.exists());
    let status = cli(&root, &["status", "--json"]);
    assert_eq!(status.status.code(), Some(0), "{status:?}");
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["verdict"], "FRESH");
    assert_eq!(status["freshnessSeal"], payload["freshnessSeal"]);
    let health = cli(&root, &["index-health", "--json"]);
    assert_eq!(health.status.code(), Some(2), "{health:?}");
    let health: Value = serde_json::from_slice(&health.stdout).unwrap();
    assert_eq!(health["binding"]["status"], "valid");
    assert_eq!(health["coverage"]["status"], "partial");
    assert_eq!(fs::read(&database).unwrap(), prior);
    assert!(!verification.exists());
    let refused = run(&root);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("INVALID_TASK_INPUT"),
        "{refused:?}"
    );
    assert!(refused.stdout.is_empty(), "{refused:?}");
    assert_eq!(fs::read(&database).unwrap(), prior);
    assert!(!verification.exists());

    git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit",
            "--allow-empty",
            "-qm",
            "new HEAD with identical source",
        ],
    );
    let stale = cli(&root, &["status", "--json"]);
    assert_eq!(stale.status.code(), Some(3), "{stale:?}");
    let stale: Value = serde_json::from_slice(&stale.stdout).unwrap();
    assert_eq!(stale["canRunHighRiskControl"], false);
    assert_eq!(stale["reasons"], serde_json::json!(["HEAD_MISMATCH"]));
    let stale = cli(&root, &["index-health", "--json"]);
    assert_eq!(stale.status.code(), Some(3), "{stale:?}");
    let stale: Value = serde_json::from_slice(&stale.stdout).unwrap();
    assert_eq!(stale["coverage"]["status"], "insufficient");
    assert_eq!(fs::read(&database).unwrap(), prior);
    assert!(!verification.exists());

    fs::write(
        root.join("docs/duplicate.md"),
        "---\ncapabilities: [Payment flow]\n---\n# Lowercase collision\n",
    )
    .unwrap();
    commit("collision");
    for command in ["status", "index-health"] {
        let refused = cli(&root, &[command, "--json"]);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("INVALID_TASK_INPUT"),
            "{refused:?}"
        );
        assert!(refused.stdout.is_empty());
    }
    let conflict = cli(&root, &["index", "--json"]);
    assert_eq!(conflict.status.code(), Some(1), "{conflict:?}");
    assert!(conflict.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&conflict.stderr),
        "ERROR PlaneAAssemblyError: FACT_ID_CONFLICT: {\"id\":\"cap:payment-flow\",\"existingKind\":\"capability\",\"incomingKind\":\"capability\"}\n"
    );
    assert_eq!(fs::read(&database).unwrap(), prior);
    assert!(!verification.exists());
}

#[cfg(feature = "native-only")]
#[test]
fn first_v1_sql_record_binds_one_excluded_python_edit() {
    for case in [
        "unstaged",
        "staged",
        "sql-edit",
        "second-python",
        "incumbent-db",
        "journal",
        "deleted",
        "late-source",
        "late-wal",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace).unwrap();
        fs::write(
            workspace.join("config.json"),
            include_str!("../../../../packages/core/src/config-defaults-v1.json"),
        )
        .unwrap();
        fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
        fs::write(
            root.join("schema.sql"),
            "CREATE TABLE account (id integer primary key);\n",
        )
        .unwrap();
        fs::write(root.join("main.py"), "def answer():\n    return 40\n").unwrap();
        fs::write(root.join("other.py"), "pass\n").unwrap();
        git(&root, &["init", "--template=", "-qb", "main"]);
        fs::create_dir(root.join(".git/hooks")).unwrap();
        git(&root, &["config", "core.autocrlf", "false"]);
        git(
            &root,
            &[
                "add",
                "-f",
                ".gitignore",
                "schema.sql",
                "main.py",
                "other.py",
            ],
        );
        git(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "-c",
                "maintenance.auto=false",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "schema and Python",
            ],
        );
        fs::write(root.join("main.py"), "def answer():\n    return 42\n").unwrap();
        match case {
            "staged" => git(&root, &["add", "-f", "main.py"]),
            "sql-edit" => fs::write(
                root.join("schema.sql"),
                "CREATE TABLE changed (id integer);\n",
            )
            .unwrap(),
            "second-python" => fs::write(root.join("other.py"), "assert True\n").unwrap(),
            "incumbent-db" => fs::write(workspace.join("semctx.db"), b"incumbent").unwrap(),
            "journal" => fs::write(workspace.join("semctx.db-wal"), b"journal").unwrap(),
            "deleted" => fs::remove_file(root.join("main.py")).unwrap(),
            _ => {}
        }
        let index = fs::read(root.join(".git/index")).unwrap();
        let output = if case.starts_with("late-") {
            use std::os::unix::fs::PermissionsExt;
            let tools = tempfile::tempdir().unwrap();
            let shim = tools.path().join("git");
            let change = if case == "late-source" {
                "printf 'def answer():\\n    return 43\\n' > main.py"
            } else {
                "printf 'late journal' > .semctx/semctx.db-wal"
            };
            fs::write(
                &shim,
                format!(
                    r#"#!/bin/sh
for staged in .semctx/.verification-state-*; do
    if [ -f "$staged" ]; then
        {change}
        break
    fi
done
exec /usr/bin/git "$@"
"#
                ),
            )
            .unwrap();
            fs::set_permissions(shim, fs::Permissions::from_mode(0o755)).unwrap();
            Command::new(env!("CARGO_BIN_EXE_semctx"))
                .current_dir(&root)
                .env("PATH", tools.path())
                .args(["index", "--record", "--json"])
                .output()
                .unwrap()
        } else {
            run(&root)
        };
        let state_path = workspace.join("verification-state.json");
        let db_path = workspace.join("semctx.db");
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        if case == "unstaged" {
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
            let report = &payload["verification"]["report"];
            assert_eq!(report["verdict"], "PASS");
            assert_eq!(report["changedFiles"], serde_json::json!(["main.py"]));
            assert_eq!(
                payload["nodeKinds"],
                serde_json::json!({"migration": 1, "repository": 1})
            );
            let state_bytes = fs::read(&state_path).unwrap();
            let state: Value = serde_json::from_slice(&state_bytes).unwrap();
            assert_eq!(state["version"], 3);
            assert_eq!(state["verdict"], report["verdict"]);
            let generation = semctx_index_write::capture_index_generation(&db_path).unwrap();
            assert_eq!(generation.metadata().len(), 10);
            let snapshot: Value =
                serde_json::from_str(&generation.metadata()["plane_a_index_snapshot_v1"]).unwrap();
            let ledger = snapshot["sidecar"]["discoveryLedger"].as_array().unwrap();
            assert!(ledger.iter().any(|entry| {
                entry["candidateIdentity"] == "python:main.py"
                    && entry["selectionDecision"] == "excluded"
                    && entry["selectionReasons"]
                        == serde_json::json!(["LEGACY_UNSUPPORTED_EXTENSION"])
            }));
            let database = fs::read(&db_path).unwrap();
            let read_cases: &[(&[&str], i32)] = &[
                (&["status", "--json"], 0),
                (&["index-health", "--json"], 2),
                (&["verify", "diff", "--json"], 0),
                (&["verify", "diff"], 0),
            ];
            for &(args, code) in read_cases {
                let read = cli(&root, args);
                assert_eq!(read.status.code(), Some(code), "{args:?}: {read:?}");
                if args == ["verify", "diff"] {
                    assert!(read.stderr.is_empty(), "{read:?}");
                    assert_eq!(
                        String::from_utf8_lossy(&read.stdout),
                        "\nVerdict: PASS\n  range         : working tree\n  changed files : 1\n  impacted nodes: 0\n\nRecommended tests\n  none\n\nFindings\n  none\n\nOK no blocking violations\n",
                    );
                    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
                    assert_eq!(
                        fs::read_to_string(root.join("main.py")).unwrap(),
                        "def answer():\n    return 42\n"
                    );
                    assert_eq!(fs::read(&state_path).unwrap(), state_bytes);
                    assert_eq!(fs::read(&db_path).unwrap(), database);
                    continue;
                }
                let result: Value = serde_json::from_slice(&read.stdout).unwrap();
                match args[0] {
                    "status" => {
                        assert_eq!(result["verdict"], "DIRTY_KNOWN");
                        assert_eq!(result["canRunHighRiskControl"], true);
                    }
                    "index-health" => assert_eq!(result["coverage"]["status"], "partial"),
                    _ => assert_eq!(&result, report),
                }
                assert_eq!(fs::read(&state_path).unwrap(), state_bytes);
                assert_eq!(fs::read(&db_path).unwrap(), database);
            }
            let config_path = workspace.join("config.json");
            let original_config = fs::read(&config_path).unwrap();
            let tools = tempfile::tempdir().unwrap();
            let shim = tools.path().join("git");
            fs::write(
                &shim,
                r#"#!/bin/sh
for arg in "$@"; do
    if [ "$arg" = log ] && [ ! -f "${0%/*}/config-changed" ]; then
        : > "${0%/*}/config-changed"
        printf ' ' >> .semctx/config.json
        break
    fi
done
exec /usr/bin/git "$@"
"#,
            )
            .unwrap();
            fs::set_permissions(shim, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            let read = Command::new(env!("CARGO_BIN_EXE_semctx"))
                .current_dir(&root)
                .env("PATH", tools.path())
                .args(["verify", "diff", "--json"])
                .output()
                .unwrap();
            let changed_config = fs::read(&config_path).unwrap();
            assert_eq!(changed_config, [&original_config[..], b" "].concat());
            assert_eq!(
                serde_json::from_slice::<Value>(&original_config).unwrap(),
                serde_json::from_slice::<Value>(&changed_config).unwrap()
            );
            assert_eq!(read.status.code(), Some(1), "{read:?}");
            assert!(
                String::from_utf8_lossy(&read.stderr).contains("INVALID_TASK_INPUT"),
                "{read:?}"
            );
            assert!(read.stdout.is_empty());
            assert_eq!(fs::read(&state_path).unwrap(), state_bytes);
            assert_eq!(fs::read(&db_path).unwrap(), database);
            fs::write(&config_path, original_config).unwrap();
            let mut forged = state;
            forged["verdict"] = "BLOCK".into();
            let forged = serde_json::to_vec(&forged).unwrap();
            fs::write(&state_path, &forged).unwrap();
            for &(args, _) in read_cases {
                let read = cli(&root, args);
                if matches!(args[0], "status" | "index-health" | "verify") {
                    assert_eq!(read.status.code(), Some(1), "{read:?}");
                    assert!(
                        String::from_utf8_lossy(&read.stderr).contains("INVALID_TASK_INPUT"),
                        "{read:?}"
                    );
                } else {
                    assert_eq!(read.status.code(), Some(2), "{args:?}: {read:?}");
                }
                assert!(read.stdout.is_empty());
                assert_eq!(fs::read(&state_path).unwrap(), forged);
                assert_eq!(fs::read(&db_path).unwrap(), database);
            }
            fs::write(&state_path, &state_bytes).unwrap();
            let journal_path = workspace.join("semctx.db-wal");
            fs::write(&journal_path, b"live journal").unwrap();
            for &(args, _) in read_cases {
                let read = cli(&root, args);
                if matches!(args[0], "status" | "index-health" | "verify") {
                    assert_eq!(read.status.code(), Some(1), "{read:?}");
                    assert!(
                        String::from_utf8_lossy(&read.stderr)
                            .contains("[STORE_ERROR] ActiveSidecars"),
                        "{read:?}"
                    );
                } else {
                    assert_eq!(read.status.code(), Some(2), "{args:?}: {read:?}");
                }
                assert!(read.stdout.is_empty());
                assert_eq!(fs::read(&state_path).unwrap(), state_bytes);
                assert_eq!(fs::read(&db_path).unwrap(), database);
                assert_eq!(fs::read(&journal_path).unwrap(), b"live journal");
            }
        } else if case.starts_with("late-") {
            assert_eq!(output.status.code(), Some(1), "{case}: {output:?}");
            let refusal = String::from_utf8_lossy(&output.stderr);
            assert!(refusal.contains("[STORE_ERROR]"), "{case}: {output:?}");
            let expected = if case == "late-source" {
                assert_eq!(
                    fs::read_to_string(root.join("main.py")).unwrap(),
                    "def answer():
    return 43
"
                );
                "excluded Python edit changed before verification state publication"
            } else {
                assert_eq!(
                    fs::read(workspace.join("semctx.db-wal")).unwrap(),
                    b"late journal"
                );
                "SQL journal sidecar is present"
            };
            assert!(refusal.contains(expected), "{case}: {output:?}");
            assert!(db_path.is_file(), "{case}");
            assert!(!state_path.exists(), "{case}");
            assert!(fs::read_dir(workspace).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".verification-state-")
            }));
        } else {
            assert_eq!(output.status.code(), Some(1), "{case}: {output:?}");
            assert!(output.stdout.is_empty(), "{case}: {output:?}");
            assert!(!state_path.exists(), "{case}");
            if case == "incumbent-db" {
                assert_eq!(fs::read(db_path).unwrap(), b"incumbent");
            } else {
                assert!(!db_path.exists(), "{case}");
            }
            if case == "journal" {
                assert_eq!(
                    fs::read(workspace.join("semctx.db-wal")).unwrap(),
                    b"journal"
                );
            }
        }
    }
}
