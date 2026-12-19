//! Native CLI integration tests for `semctx control plan`.
#![cfg(all(any(unix, windows), feature = "native-only"))]

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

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

fn run_semctx(root: &Path, git_config: &Path, args: &[&str]) -> Output {
    let bin_dir = native_bin_dir();
    let native_exe = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    let git_client = if cfg!(windows) { "git.exe" } else { "git" };
    let git_dir = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .find(|dir| dir.join(git_client).is_file())
        .expect("git must be on PATH");
    let path = std::env::join_paths([bin_dir, git_dir.as_path()]).unwrap();
    Command::new(&native_exe)
        .current_dir(root)
        .env_remove("SEMCTX_ROOT")
        .env("NO_COLOR", "1")
        .env("PATH", path)
        .env("GIT_CONFIG_GLOBAL", git_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .unwrap()
}

fn run_git(root: &Path, git_config: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", git_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?} failed: {output:?}");
}

fn setup_authored_sql_repo(evidence_status: &str) -> (tempfile::TempDir, tempfile::NamedTempFile) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git_config = tempfile::NamedTempFile::new().unwrap();

    run_git(root, git_config.path(), &["init", "-q"]);
    run_git(
        root,
        git_config.path(),
        &["config", "core.autocrlf", "false"],
    );
    run_git(
        root,
        git_config.path(),
        &[
            "config",
            "core.excludesFile",
            git_config.path().to_str().unwrap(),
        ],
    );
    run_git(
        root,
        git_config.path(),
        &["config", "user.email", "fixture@example.test"],
    );
    run_git(root, git_config.path(), &["config", "user.name", "Fixture"]);

    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(
        root.join("migrations/001.sql"),
        "CREATE TABLE account (id INTEGER PRIMARY KEY);\n",
    )
    .unwrap();

    let init = run_semctx(root, git_config.path(), &["init", "--json"]);
    assert!(init.status.success(), "init failed: {init:?}");

    let workspace = root.join(".semctx");
    let change = "change change.account\n  statement: Confirm the accounting change\n  status: active\n  requires_evidence: evidence.account\n";
    fs::create_dir_all(workspace.join("semantic/changes")).unwrap();
    fs::create_dir_all(workspace.join("working")).unwrap();
    fs::write(
        workspace.join("semantic/changes/change.account.sem"),
        change,
    )
    .unwrap();
    fs::write(
        workspace.join("semantic/evidence.sem"),
        format!(
            "evidence evidence.account\n  statement: Query is reviewed\n  status: {evidence_status}\n"
        ),
    )
    .unwrap();
    fs::write(workspace.join("working/active-change.sem"), change).unwrap();

    run_git(
        root,
        git_config.path(),
        &["add", "-f", ".semctx/semantic", "migrations/001.sql"],
    );
    run_git(root, git_config.path(), &["add", "-A"]);
    run_git(
        root,
        git_config.path(),
        &["commit", "-qm", "authored change fixture"],
    );

    let index = run_semctx(root, git_config.path(), &["index", "--json"]);
    assert!(index.status.success(), "index failed: {index:?}");
    assert!(workspace.join("semctx.db").is_file());

    (dir, git_config)
}

#[test]
fn control_plan_rejects_bad_usage_invalid_files_and_symlinks_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git_config = tempfile::NamedTempFile::new().unwrap();

    let usage = run_semctx(root, git_config.path(), &["control", "plan"]);
    assert_eq!(usage.status.code(), Some(1), "{usage:?}");
    assert!(
        String::from_utf8_lossy(&usage.stderr).contains("usage: semctx control plan <change-id>")
    );

    let missing_target = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.account",
            "--target",
            "absent.json",
        ],
    );
    assert_eq!(missing_target.status.code(), Some(1), "{missing_target:?}");
    assert!(String::from_utf8_lossy(&missing_target.stderr).contains("does not exist"));

    let broken_path = root.join("broken.json");
    fs::write(&broken_path, "{").unwrap();
    let broken = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.account",
            "--target",
            "broken.json",
        ],
    );
    assert_eq!(broken.status.code(), Some(1), "{broken:?}");
    assert!(String::from_utf8_lossy(&broken.stderr).contains("not valid JSON"));

    let array_path = root.join("array.json");
    fs::write(&array_path, "[]").unwrap();
    let array = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.account",
            "--target",
            "array.json",
        ],
    );
    assert_eq!(array.status.code(), Some(1), "{array:?}");
    assert!(String::from_utf8_lossy(&array.stderr).contains("JSON object"));

    let invalid_schema_path = root.join("bad-schema.json");
    fs::write(&invalid_schema_path, "{}").unwrap();
    let invalid_schema = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.account",
            "--target",
            "bad-schema.json",
        ],
    );
    assert_eq!(invalid_schema.status.code(), Some(1), "{invalid_schema:?}");
    assert!(
        String::from_utf8_lossy(&invalid_schema.stderr)
            .contains("failed Plane C schema validation")
    );

    let delta_path = root.join("delta.json");
    fs::write(
        &delta_path,
        serde_json::to_string(&json!({
            "currentSnapshotId": "current:1",
            "targetSnapshotId": "target:1",
            "added": [],
            "removed": [],
            "changed": [],
            "addedRelations": [],
            "removedRelations": [],
            "changedRelations": [],
            "changedInvariantIds": [],
        }))
        .unwrap(),
    )
    .unwrap();
    let delta_only = run_semctx(
        root,
        git_config.path(),
        &["control", "plan", "change.account", "--delta", "delta.json"],
    );
    assert_eq!(delta_only.status.code(), Some(1), "{delta_only:?}");
    assert!(
        String::from_utf8_lossy(&delta_only.stderr)
            .contains("delta requires an explicit target architecture")
    );

    let dir_target = run_semctx(
        root,
        git_config.path(),
        &["control", "plan", "change.account", "--target", "."],
    );
    assert_eq!(dir_target.status.code(), Some(1), "{dir_target:?}");
    assert!(String::from_utf8_lossy(&dir_target.stderr).contains("regular file"));

    #[cfg(unix)]
    {
        let real = root.join("real-target.json");
        fs::write(&real, "{}").unwrap();
        let link = root.join("symlink-target.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let out = run_semctx(
            root,
            git_config.path(),
            &[
                "control",
                "plan",
                "change.account",
                "--target",
                "symlink-target.json",
            ],
        );
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("regular file"));
    }

    #[cfg(windows)]
    {
        let real_dir = root.join("real-dir");
        fs::create_dir(&real_dir).unwrap();
        let junction = root.join("junction-target");
        let created = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&real_dir)
            .output()
            .unwrap();
        assert!(created.status.success(), "{created:?}");
        let out = run_semctx(
            root,
            git_config.path(),
            &[
                "control",
                "plan",
                "change.account",
                "--target",
                "junction-target",
            ],
        );
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("regular file"));
    }

    assert!(!root.join(".semctx").exists());
}

#[test]
fn control_plan_supports_target_and_delta_end_to_end_including_ready_verdict() {
    let (dir, git_config) = setup_authored_sql_repo("tested");
    let root = dir.path();

    // 1. Without --target -> BLOCKED (target_architecture_missing)
    let without_target = run_semctx(
        root,
        git_config.path(),
        &["control", "plan", "change.account", "--json"],
    );
    assert_eq!(without_target.status.code(), Some(0), "{without_target:?}");
    let blocked: Value = serde_json::from_slice(&without_target.stdout).unwrap();
    assert_eq!(blocked["plan"]["status"], "BLOCKED");
    assert_eq!(
        blocked["plan"]["blockedReason"],
        "target_architecture_missing"
    );
    assert_eq!(
        blocked["plan"]["outstandingObligations"],
        json!(["target_reviewed"])
    );
    let current_id = blocked["plan"]["current"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let planning_commit = blocked["plan"]["planningCommit"]
        .as_str()
        .unwrap()
        .to_owned();

    let without_target_text = run_semctx(
        root,
        git_config.path(),
        &["control", "plan", "change.account"],
    );
    assert_eq!(without_target_text.status.code(), Some(0));
    let text = String::from_utf8(without_target_text.stdout).unwrap();
    assert!(
        text.trim().starts_with("BLOCKED migration:change.account:")
            && text.trim().ends_with(": target_architecture_missing"),
        "unexpected text: {text:?}"
    );

    // 2. With non-empty --target containing an L4 invariant + relation -> READY
    let external = tempfile::tempdir().unwrap();
    let target_file = external.path().join("target-architecture.json");
    let target_snapshot = json!({
        "id": "target:account-v2",
        "commit": planning_commit,
        "capturedAt": "2026-07-23T12:00:00.000Z",
        "elements": [
            {
                "id": "semantic:invariant.account.unique",
                "level": 4,
                "category": "invariant",
                "fingerprint": "fp-inv-1"
            },
            {
                "id": "semantic:capability.account.ledger",
                "level": 3,
                "category": "capability",
                "fingerprint": "fp-cap-1"
            }
        ],
        "relations": [
            {
                "from": "semantic:capability.account.ledger",
                "to": "semantic:invariant.account.unique",
                "relation": "preserves",
                "fingerprint": "fp-rel-1"
            }
        ]
    });
    fs::write(
        &target_file,
        serde_json::to_string(&target_snapshot).unwrap(),
    )
    .unwrap();

    let ready_out = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.account",
            "--target",
            target_file.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(ready_out.status.code(), Some(0), "{ready_out:?}");
    let ready: Value = serde_json::from_slice(&ready_out.stdout).unwrap();
    assert_eq!(ready["plan"]["status"], "READY");
    assert!(ready["plan"].get("blockedReason").is_none());
    assert_eq!(ready["plan"]["steps"].as_array().unwrap().len(), 8);
    assert_eq!(ready["plan"]["delta"]["added"].as_array().unwrap().len(), 2);
    assert_eq!(
        ready["plan"]["delta"]["addedRelations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        ready["plan"]["delta"]["changedInvariantIds"],
        json!(["semantic:invariant.account.unique"])
    );
    for step in ready["plan"]["steps"].as_array().unwrap() {
        assert_eq!(step["changesL4Invariant"], true);
        assert_eq!(
            step["affectedCoordinateIds"],
            json!([
                "semantic:capability.account.ledger",
                "semantic:invariant.account.unique"
            ])
        );
    }

    let ready_text_out = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.account",
            "--target",
            target_file.to_str().unwrap(),
        ],
    );
    assert_eq!(ready_text_out.status.code(), Some(0));
    let ready_text = String::from_utf8(ready_text_out.stdout).unwrap();
    assert!(
        ready_text.trim()
            == format!("READY migration:change.account:{current_id}->target:account-v2"),
        "unexpected ready text: {ready_text:?}"
    );

    // 3. With matching --delta (even with reversed element order) -> READY
    let matching_delta_file = external.path().join("matching-delta.json");
    let mut matching_delta = ready["plan"]["delta"].clone();
    matching_delta["added"].as_array_mut().unwrap().reverse();
    fs::write(
        &matching_delta_file,
        serde_json::to_string(&matching_delta).unwrap(),
    )
    .unwrap();
    let ready_with_delta = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.account",
            "--target",
            target_file.to_str().unwrap(),
            "--delta",
            matching_delta_file.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(
        ready_with_delta.status.code(),
        Some(0),
        "{ready_with_delta:?}"
    );
    let ready_delta_report: Value = serde_json::from_slice(&ready_with_delta.stdout).unwrap();
    assert_eq!(ready_delta_report["plan"]["status"], "READY");

    // 4. With inconsistent --delta -> BLOCKED (architecture_delta_inconsistent)
    let mismatch_delta_file = external.path().join("mismatch-delta.json");
    fs::write(
        &mismatch_delta_file,
        serde_json::to_string(&json!({
            "currentSnapshotId": current_id,
            "targetSnapshotId": "target:account-v2",
            "added": [],
            "removed": [],
            "changed": [],
            "addedRelations": [],
            "removedRelations": [],
            "changedRelations": [],
            "changedInvariantIds": []
        }))
        .unwrap(),
    )
    .unwrap();
    let mismatch_out = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.account",
            "--target",
            target_file.to_str().unwrap(),
            "--delta",
            mismatch_delta_file.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(mismatch_out.status.code(), Some(0), "{mismatch_out:?}");
    let mismatch: Value = serde_json::from_slice(&mismatch_out.stdout).unwrap();
    assert_eq!(mismatch["plan"]["status"], "BLOCKED");
    assert_eq!(
        mismatch["plan"]["blockedReason"],
        "architecture_delta_inconsistent"
    );

    // 5. Unknown change contract -> exit 1
    let unknown = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.unknown",
            "--target",
            target_file.to_str().unwrap(),
        ],
    );
    assert_eq!(unknown.status.code(), Some(1), "{unknown:?}");
    assert!(
        String::from_utf8_lossy(&unknown.stderr)
            .contains("change contract not found: change.unknown")
    );
}

#[test]
fn control_plan_stays_blocked_when_required_evidence_is_unsatisfied_even_with_target() {
    let (dir, git_config) = setup_authored_sql_repo("proposed");
    let root = dir.path();

    let external = tempfile::tempdir().unwrap();
    let target_file = external.path().join("target.json");
    fs::write(
        &target_file,
        serde_json::to_string(&json!({
            "id": "target:empty",
            "commit": "git:head",
            "capturedAt": "2026-07-23T12:00:00.000Z",
            "elements": [],
            "relations": []
        }))
        .unwrap(),
    )
    .unwrap();

    let out = run_semctx(
        root,
        git_config.path(),
        &[
            "control",
            "plan",
            "change.account",
            "--target",
            target_file.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["plan"]["status"], "BLOCKED");
    assert_eq!(
        report["plan"]["blockedReason"],
        "required_evidence_unsatisfied"
    );
    assert_eq!(report["plan"]["target"]["id"], "target:empty");
}
