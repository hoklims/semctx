#![cfg(unix)]

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const MIGRATION: &str =
    "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n";

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn native(root: &Path, args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .args(args)
        .env("PATH", "/usr/bin:/bin")
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    output
}

#[test]
fn matches_recorded_bun_formats_and_state_after_rebuilt_dirty_sql_index() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!(
            "../../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(root.join("schema.sql"), MIGRATION).unwrap();
    fs::write(
        root.join("invoice.sql"),
        "CREATE TABLE invoice (id integer);\n",
    )
    .unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["add", ".gitignore", "schema.sql", "invoice.sql"]);
    git(&root, &["commit", "-qm", "fixture"]);
    native(&root, &["index", "--record", "--json"]);
    let state_path = workspace.join("verification-state.json");
    let clean_state = fs::read(&state_path).unwrap();
    for (args, expected) in [
        (
            &["verify", "diff"][..],
            include_bytes!("../fixtures/verify-output/healthy-text.stdout").as_slice(),
        ),
        (
            &["verify", "diff", "--format"][..],
            include_bytes!("../fixtures/verify-output/healthy-text.stdout").as_slice(),
        ),
        (
            &["verify", "diff", "--format", "github"][..],
            include_bytes!("../fixtures/verify-output/healthy-github.stdout").as_slice(),
        ),
    ] {
        let output = native(&root, args);
        assert_eq!(output.stdout, expected, "{args:?}");
        assert!(output.stderr.is_empty());
    }
    assert_eq!(fs::read(&state_path).unwrap(), clean_state);

    fs::write(
        root.join("schema.sql"),
        MIGRATION.replace("id integer", "id text"),
    )
    .unwrap();
    native(&root, &["index", "--json"]);
    assert_eq!(fs::read(&state_path).unwrap(), clean_state);
    let output = native(&root, &["verify", "diff", "--format", "text"]);
    assert_eq!(
        output.stdout,
        include_bytes!("../fixtures/verify-output/dirty-text.stdout")
    );
    assert!(output.stderr.is_empty());
    assert_eq!(fs::read(&state_path).unwrap(), clean_state);

    let output = native(&root, &["verify", "diff", "--root", ".", "--record"]);
    assert_eq!(
        output.stdout,
        include_bytes!("../fixtures/verify-output/dirty-text-recorded.stdout")
    );
    assert!(output.stderr.is_empty());
    let clean: Value = serde_json::from_slice(&clean_state).unwrap();
    let recorded: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_ne!(recorded["analyzedSourceHash"], clean["analyzedSourceHash"]);
    assert_eq!(recorded["verdict"], "PASS");

    let output = native(&root, &["verify", "diff", "--record", "--format", "github"]);
    assert_eq!(
        output.stdout,
        include_bytes!("../fixtures/verify-output/healthy-github.stdout")
    );
    assert!(output.stderr.is_empty());
    let final_state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(
        final_state["analyzedSourceHash"],
        recorded["analyzedSourceHash"]
    );
    assert_eq!(final_state["verdict"], "PASS");
}

#[test]
#[cfg(feature = "native-only")]
fn explicit_sql_range_observes_commit_history_without_writing() {
    fn git_text(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!(
            "../../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        ),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["config", "advice.graftFileDeprecated", "false"]);
    let schema = root.join("schema.sql");
    fs::write(&schema, "CREATE TABLE account (id integer);\n").unwrap();
    git(&root, &["add", ".gitignore", "schema.sql"]);
    git(&root, &["commit", "-qm", "root"]);
    let original = git_text(&root, &["rev-parse", "HEAD"]);
    fs::write(
        &schema,
        "CREATE TABLE account (id integer);\nCREATE TABLE audit (id integer);\n",
    )
    .unwrap();
    git(&root, &["commit", "-qam", "base"]);
    git(&root, &["tag", "base"]);
    let base = git_text(&root, &["rev-parse", "HEAD"]);
    fs::write(
        &schema,
        "CREATE TABLE account (id integer);\nCREATE TABLE audit (id integer);\nCREATE TABLE invoice (id integer);\n",
    )
    .unwrap();
    git(&root, &["commit", "-qam", "head"]);
    git(&root, &["tag", "tip"]);
    let head = git_text(&root, &["rev-parse", "HEAD"]);
    native(&root, &["index", "--record", "--json"]);

    let observed_files = ["config.json", "semctx.db", "verification-state.json"];
    let workspace_bytes = || observed_files.map(|name| fs::read(workspace.join(name)).unwrap());
    let before = workspace_bytes();
    let args = [
        "verify", "diff", "--base", "base", "--head", "tip", "--json",
    ];
    let candidate = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_semctx"));
        command
            .current_dir(&root)
            .args(args)
            .env("PATH", "/usr/bin:/bin")
            .env("NO_COLOR", "1");
        command
    };
    let positive = candidate().output().unwrap();
    assert!(positive.status.success(), "{positive:?}");
    assert!(positive.stderr.is_empty());
    let report: Value = serde_json::from_slice(&positive.stdout).unwrap();
    assert_eq!(
        report,
        serde_json::json!({
            "schemaVersion": 1, "verdict": "PASS", "base": "base", "head": "tip",
            "mergeBase": base, "range": format!("{}..{}", &base[..12], &head[..12]),
            "changedFiles": ["schema.sql"], "changedSymbols": [], "impactedContracts": [],
            "impactedInvariants": [], "recommendedTests": [], "contradictions": [],
            "unknowns": [], "findings": [], "summary": {"blockCount": 0, "warnCount": 0}
        })
    );

    #[cfg(feature = "native-only")]
    {
        use std::os::unix::fs::PermissionsExt;

        let destination = tempfile::tempdir().unwrap();
        let directory = destination.path().canonicalize().unwrap();
        let path = directory.join("report.json");
        let index = fs::read(root.join(".git/index")).unwrap();
        let command = |base_arg: &str, head_arg: Option<&str>| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_semctx"));
            command
                .current_dir(&root)
                .args(["verify", "diff", "--base", base_arg, "--format", "json"])
                .env("PATH", "/usr/bin:/bin")
                .env("NO_COLOR", "1");
            if let Some(head_arg) = head_arg {
                command.args(["--head", head_arg]);
            }
            command
        };
        git(&root, &["update-ref", "--no-deref", "HEAD", &head]);
        git(&root, &["branch", "-f", "main", &base]);
        for (base_arg, head_arg) in [
            (base.as_str(), Some(head.as_str())),
            (base.as_str(), None),
            (base.as_str(), Some("HEAD")),
            ("main", None),
            ("main", Some("HEAD")),
        ] {
            let expected = command(base_arg, head_arg).output().unwrap();
            assert!(expected.status.success(), "{expected:?}");
            let json: Value = serde_json::from_slice(&expected.stdout).unwrap();
            assert_eq!(json["base"], base_arg);
            assert_eq!(json["head"], head_arg.unwrap_or("HEAD"));
            let written = command(base_arg, head_arg)
                .arg("--output")
                .arg(&path)
                .output()
                .unwrap();
            assert_eq!(written.status, expected.status);
            assert_eq!(written.stdout, expected.stdout);
            assert_eq!(written.stderr, expected.stderr);
            assert_eq!(fs::read(&path).unwrap(), expected.stdout);
            assert_eq!(workspace_bytes(), before);
            assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
            fs::remove_file(&path).unwrap();
        }

        let tools = tempfile::tempdir().unwrap();
        let shim = tools.path().join("git");
        fs::write(
            &shim,
            r#"#!/bin/sh
for arg do
    if [ "$arg" = merge-base ]; then
        for stage in "$SEMCTX_TEST_OUTPUT_PARENT"/.semctx-report-*.tmp; do
            if [ -f "$stage" ]; then
                if [ -n "$SEMCTX_TEST_NEW_HEAD" ]; then
                    /usr/bin/git update-ref HEAD "$SEMCTX_TEST_NEW_HEAD" "$SEMCTX_TEST_OLD_HEAD" || exit 91
                elif [ -n "$SEMCTX_TEST_NEW_MAIN" ]; then
                    current=$(/usr/bin/git rev-parse --verify refs/heads/main) || exit 91
                    if [ "$current" != "$SEMCTX_TEST_NEW_MAIN" ]; then
                        /usr/bin/git update-ref refs/heads/main "$SEMCTX_TEST_NEW_MAIN" "$SEMCTX_TEST_OLD_MAIN" || exit 91
                    fi
                else
                    printf '%s\n' "$SEMCTX_TEST_GRAFT" > .git/info/grafts
                fi
                break
            fi
        done
        break
    fi
done
exec /usr/bin/git "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        let staged = |base_arg, head_arg| {
            let mut command = command(base_arg, head_arg);
            command
                .arg("--output")
                .arg(&path)
                .env("PATH", format!("{}:/usr/bin:/bin", tools.path().display()))
                .env("SEMCTX_TEST_OUTPUT_PARENT", &directory);
            command
        };
        let assert_refused = |refused: Output| {
            assert_eq!(refused.status.code(), Some(1), "{refused:?}");
            assert!(refused.stdout.is_empty());
            assert!(
                String::from_utf8_lossy(&refused.stderr)
                    .contains("verification inputs changed before report publication")
            );
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
            assert_eq!(workspace_bytes(), before);
            assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        };

        let refused = staged(&base, Some(head.as_str()))
            .env("SEMCTX_TEST_GRAFT", format!("{head} {original}"))
            .env_remove("SEMCTX_TEST_NEW_HEAD")
            .output()
            .unwrap();
        let graft = root.join(".git/info/grafts");
        assert_eq!(
            fs::read_to_string(&graft).unwrap(),
            format!("{head} {original}\n")
        );
        assert_refused(refused);
        fs::remove_file(graft).unwrap();

        let tree = git_text(&root, &["rev-parse", "HEAD^{tree}"]);
        let next_head = git_text(
            &root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit-tree",
                &tree,
                "-p",
                &head,
                "-m",
                "Same tree, different current HEAD",
            ],
        );
        for head_arg in [Some(head.as_str()), None, Some("HEAD")] {
            let refused = staged(&base, head_arg)
                .env("SEMCTX_TEST_OLD_HEAD", &head)
                .env("SEMCTX_TEST_NEW_HEAD", &next_head)
                .output()
                .unwrap();
            assert_eq!(git_text(&root, &["rev-parse", "HEAD"]), next_head);
            assert_eq!(git_text(&root, &["rev-parse", "HEAD^{tree}"]), tree);
            assert_eq!(git_text(&root, &["merge-base", &base, &head]), base);
            assert_refused(refused);
            git(&root, &["update-ref", "HEAD", &head, &next_head]);
        }
        let moved_branch = staged("main", Some("HEAD"))
            .env("SEMCTX_TEST_OLD_MAIN", &base)
            .env("SEMCTX_TEST_NEW_MAIN", &original)
            .output()
            .unwrap();
        assert_eq!(git_text(&root, &["rev-parse", "HEAD"]), head);
        assert_eq!(git_text(&root, &["rev-parse", "main"]), original);
        assert_refused(moved_branch);

        git(&root, &["branch", "-D", "main"]);
        git(&root, &["tag", "main", &base]);
        let tag_only = command("main", None)
            .arg("--output")
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(tag_only.status.code(), Some(1), "{tag_only:?}");
        assert!(tag_only.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&tag_only.stderr).contains("INVALID_TASK_INPUT"),
            "{tag_only:?}"
        );
        assert!(!path.exists());
        assert_eq!(workspace_bytes(), before);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    }

    let graft = root.join(".git/info/grafts");
    fs::write(&graft, format!("{head} {original}\n")).unwrap();
    assert_eq!(git_text(&root, &["merge-base", "base", "tip"]), original);
    let refused = |command: &mut Command| {
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("[GIT_BASE_UNAVAILABLE]"),
            "{output:?}"
        );
        assert_eq!(workspace_bytes(), before);
    };
    refused(candidate().env("GIT_GRAFT_FILE", root.join("absent")));
    fs::remove_file(&graft).unwrap();

    let shallow = root.join(".git/shallow");
    fs::write(&shallow, format!("{head}\n")).unwrap();
    assert_eq!(
        git_text(&root, &["rev-parse", "--is-shallow-repository"]),
        "true"
    );
    refused(candidate().env("GIT_SHALLOW_FILE", root.join("absent")));
    fs::remove_file(&shallow).unwrap();

    let override_file = workspace.join("ignored-graft");
    fs::write(&override_file, format!("{head} {original}\n")).unwrap();
    let without_overrides = candidate()
        .env("GIT_GRAFT_FILE", &override_file)
        .env("GIT_SHALLOW_FILE", &override_file)
        .output()
        .unwrap();
    assert!(without_overrides.status.success(), "{without_overrides:?}");
    assert_eq!(without_overrides.stderr, positive.stderr);
    assert_eq!(without_overrides.stdout, positive.stdout);
    assert_eq!(workspace_bytes(), before);
}
