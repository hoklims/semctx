use super::{git, index, initialize_git, refuses, repository, success};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn record_cli(binary: &Path, root: &Path, args: &[&str]) -> Output {
    Command::new(binary)
        .current_dir(root)
        .arg("index")
        .arg("--record")
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn setup_ts_repo(service_ts: &str) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let (temp, root, binary) = repository();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(root.join("src/service.ts"), service_ts).unwrap();
    initialize_git(&root);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "initial"]);
    (temp, root, binary)
}

#[test]
fn index_record_recovers_stale_dirty_and_moved_head_baselines() {
    let base = "export interface ServiceContract {\n  value: number;\n}\n";
    let (_temp, root, binary) = setup_ts_repo(base);

    let first = success(record_cli(&binary, &root, &["--json"]));
    assert_eq!(first["indexed"], true);
    assert_eq!(first["verification"]["recorded"], true);
    assert_eq!(first["verification"]["report"]["verdict"], "PASS");

    let state_path = root.join(".semctx/verification-state.json");
    let first_bytes = fs::read(&state_path).unwrap();
    let first_state: Value = serde_json::from_slice(&first_bytes).unwrap();
    assert_eq!(first_state["version"], 3);
    assert_eq!(
        first_state["recordedAt"],
        first["freshnessSeal"]["indexedAt"]
    );

    fs::write(
        root.join("src/service.ts"),
        "export interface ServiceContract {\n  value: number;\n  count: number;\n}\n",
    )
    .unwrap();

    let stale_status = Command::new(&binary)
        .args(["status", "--json", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(stale_status.status.code(), Some(3), "{stale_status:?}");

    let plain_rebuild = success(index(&binary, &root));
    assert_eq!(plain_rebuild["indexed"], true);
    assert!(plain_rebuild.get("verification").is_none());
    assert_eq!(fs::read(&state_path).unwrap(), first_bytes);

    let recovered = success(record_cli(&binary, &root, &["--json"]));
    assert_eq!(recovered["verification"]["recorded"], true);
    assert_eq!(recovered["verification"]["report"]["verdict"], "WARN");
    assert_eq!(
        recovered["verification"]["report"]["changedFiles"],
        json!(["src/service.ts"])
    );
    assert!(
        recovered["verification"]["report"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["rule"] == "contract_changed_without_test"
                && item["severity"] == "warn")
    );

    let updated_state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(updated_state["version"], 3);
    assert_eq!(updated_state["verdict"], "WARN");
    assert_eq!(
        updated_state["recordedAt"],
        recovered["freshnessSeal"]["indexedAt"]
    );

    let status_after = success(
        Command::new(&binary)
            .args(["status", "--json", "--root"])
            .arg(&root)
            .output()
            .unwrap(),
    );
    assert_eq!(status_after["verdict"], "DIRTY_KNOWN");
    assert_eq!(status_after["canRunHighRiskControl"], true);

    let verify_after = Command::new(&binary)
        .args(["verify", "diff", "--json", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(verify_after.status.code(), Some(0), "{verify_after:?}");
    let verify_report: Value = serde_json::from_slice(&verify_after.stdout).unwrap();
    assert_eq!(verify_report, recovered["verification"]["report"]);

    let sem_check = success(
        Command::new(&binary)
            .args(["semantic", "check", "--json", "--root"])
            .arg(&root)
            .output()
            .unwrap(),
    );
    assert_eq!(sem_check["reasonCodes"], json!([]));

    fs::write(root.join("src/extra.ts"), "export const extra = 1;\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "moved head"]);

    let text_recovery = record_cli(&binary, &root, &[]);
    assert!(
        text_recovery.status.success(),
        "{}",
        String::from_utf8_lossy(&text_recovery.stderr)
    );
    let text_out = String::from_utf8_lossy(&text_recovery.stdout);
    assert!(text_out.contains("Recovery verification"), "{text_out}");
    assert!(
        text_out.contains("recorded verification state ->"),
        "{text_out}"
    );

    let fresh_status = success(
        Command::new(&binary)
            .args(["status", "--json", "--root"])
            .arg(&root)
            .output()
            .unwrap(),
    );
    assert_eq!(fresh_status["verdict"], "FRESH");
    assert_eq!(fresh_status["canRunHighRiskControl"], true);
}

#[test]
fn index_record_persists_block_verdict_with_exit_3_and_upgrades_superseded_baseline() {
    let guarded = concat!(
        "/** @tag security */\n",
        "export function authorize(): boolean {\n",
        "  return true;\n",
        "}\n"
    );
    let (_temp, root, binary) = setup_ts_repo(guarded);
    success(record_cli(&binary, &root, &["--json"]));

    fs::write(
        root.join("src/service.ts"),
        concat!(
            "/** @tag security */\n",
            "export function authorize(): boolean {\n",
            "  return false;\n",
            "}\n"
        ),
    )
    .unwrap();
    let blocked = record_cli(&binary, &root, &["--json"]);
    assert_eq!(
        blocked.status.code(),
        Some(3),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&blocked.stdout),
        String::from_utf8_lossy(&blocked.stderr)
    );
    let blocked_payload: Value = serde_json::from_slice(&blocked.stdout).unwrap();
    assert_eq!(blocked_payload["verification"]["recorded"], true);
    assert_eq!(
        blocked_payload["verification"]["report"]["verdict"],
        "BLOCK"
    );

    let state_path = root.join(".semctx/verification-state.json");
    let blocked_state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(blocked_state["version"], 3);
    assert_eq!(blocked_state["verdict"], "BLOCK");

    let follow = Command::new(&binary)
        .args(["verify", "diff", "--json", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(follow.status.code(), Some(3), "{follow:?}");
    let follow_report: Value = serde_json::from_slice(&follow.stdout).unwrap();
    assert_eq!(follow_report, blocked_payload["verification"]["report"]);

    let zero_digest = format!("sha256:{}", "0".repeat(64));
    fs::write(
        &state_path,
        json!({
            "version": 1,
            "diffHash": zero_digest,
            "verdict": "PASS",
            "recordedAt": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    fs::write(root.join("src/service.ts"), guarded).unwrap();
    let upgraded = success(record_cli(&binary, &root, &["--json"]));
    assert_eq!(upgraded["verification"]["recorded"], true);
    let v3_state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(v3_state["version"], 3);
}

#[test]
fn index_record_refuses_unsafe_or_invalid_inputs_before_rebuild_without_partial_marker() {
    let base = "export function service(): number {\n  return 1;\n}\n";
    let (_temp, root, binary) = setup_ts_repo(base);
    success(record_cli(&binary, &root, &["--json"]));

    let db_path = root.join(".semctx/semctx.db");
    let state_path = root.join(".semctx/verification-state.json");
    let original_db = fs::read(&db_path).unwrap();
    let original_state = fs::read(&state_path).unwrap();

    fs::write(&state_path, "{malformed").unwrap();
    let corrupt_out = record_cli(&binary, &root, &["--json"]);
    assert!(corrupt_out.stdout.is_empty(), "{corrupt_out:?}");
    refuses(corrupt_out, "INVALID_TASK_INPUT");
    assert_eq!(fs::read(&db_path).unwrap(), original_db);
    assert_eq!(fs::read_to_string(&state_path).unwrap(), "{malformed");

    fs::write(&state_path, r#"{"version": 99}"#).unwrap();
    let invalid_version = record_cli(&binary, &root, &["--json"]);
    assert!(invalid_version.stdout.is_empty(), "{invalid_version:?}");
    refuses(invalid_version, "INVALID_TASK_INPUT");
    assert_eq!(fs::read(&db_path).unwrap(), original_db);
    assert_eq!(
        fs::read_to_string(&state_path).unwrap(),
        r#"{"version": 99}"#
    );

    fs::write(&state_path, &original_state).unwrap();
    fs::create_dir_all(root.join(".semctx/working")).unwrap();
    let active_pointer = root.join(".semctx/working/active-change.sem");
    fs::write(&active_pointer, "broken pointer\n").unwrap();
    let pointer_out = record_cli(&binary, &root, &["--json"]);
    assert!(pointer_out.stdout.is_empty(), "{pointer_out:?}");
    refuses(pointer_out, "CONFIG_INVALID");
    assert_eq!(fs::read(&db_path).unwrap(), original_db);
    assert_eq!(fs::read(&state_path).unwrap(), original_state);
    fs::remove_file(&active_pointer).unwrap();

    let untracked = root.join("src/untracked.ts");
    fs::write(&untracked, "export const added = 1;\n").unwrap();
    let untracked_out = record_cli(&binary, &root, &["--json"]);
    assert_eq!(untracked_out.status.code(), Some(1), "{untracked_out:?}");
    let untracked_stderr = String::from_utf8_lossy(&untracked_out.stderr);
    assert!(
        untracked_stderr.contains("INVALID_TASK_INPUT"),
        "{untracked_out:?}"
    );
    let untracked_json: Value = serde_json::from_slice(&untracked_out.stdout).unwrap();
    assert_eq!(
        untracked_json,
        json!({"untrackedPaths": ["src/untracked.ts"]})
    );
    assert_eq!(fs::read(&db_path).unwrap(), original_db);
    assert_eq!(fs::read(&state_path).unwrap(), original_state);

    git(&root, &["add", "-N", "src/untracked.ts"]);
    let intent_out = record_cli(&binary, &root, &["--json"]);
    assert!(intent_out.stdout.is_empty(), "{intent_out:?}");
    refuses(intent_out, "INVALID_TASK_INPUT");
    assert_eq!(fs::read(&db_path).unwrap(), original_db);
    assert_eq!(fs::read(&state_path).unwrap(), original_state);
    git(&root, &["reset", "HEAD", "--", "src/untracked.ts"]);
    fs::remove_file(&untracked).unwrap();

    git(
        &root,
        &["update-index", "--skip-worktree", "src/service.ts"],
    );
    let hidden_out = record_cli(&binary, &root, &["--json"]);
    assert!(hidden_out.stdout.is_empty(), "{hidden_out:?}");
    refuses(hidden_out, "INVALID_TASK_INPUT");
    assert_eq!(fs::read(&db_path).unwrap(), original_db);
    assert_eq!(fs::read(&state_path).unwrap(), original_state);
    git(
        &root,
        &["update-index", "--no-skip-worktree", "src/service.ts"],
    );

    let bad_workers = record_cli(&binary, &root, &["--workers", "9", "--json"]);
    assert!(bad_workers.stdout.is_empty(), "{bad_workers:?}");
    refuses(bad_workers, "INVALID_TASK_INPUT");
}

#[test]
fn index_record_supports_qualified_static_v1_and_worker_options() {
    let base = "export interface QualifiedContract {\n  id: number;\n}\n";
    let (_temp, root, binary) = setup_ts_repo(base);

    let mut cfg: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".semctx/config.json")).unwrap())
            .unwrap();
    cfg["version"] = json!(2);
    cfg["selectionMode"] = json!("qualified-static-v1");
    cfg["analysisProfile"] = json!("public-monorepo-static-v1");
    cfg["include"] = json!(["src/**/*"]);
    cfg["languages"] = json!({"typescript": "on", "javascript": "on"});
    fs::write(
        root.join(".semctx/config.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();
    git(&root, &["add", "-f", ".semctx/config.json"]);
    git(&root, &["commit", "-q", "-m", "qualified config"]);

    let initial_qualified = record_cli(&binary, &root, &["--json", "--workers", "auto"]);
    assert_eq!(
        initial_qualified.status.code(),
        Some(3),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&initial_qualified.stdout),
        String::from_utf8_lossy(&initial_qualified.stderr)
    );
    let initial_payload: Value = serde_json::from_slice(&initial_qualified.stdout).unwrap();
    assert_eq!(
        initial_payload["verification"]["report"]["analysisAdmission"]["status"],
        "rejected"
    );

    fs::write(
        root.join("src/service.ts"),
        "export interface QualifiedContract {\n  id: number;\n  name: string;\n}\n",
    )
    .unwrap();
    let recovered = success(record_cli(&binary, &root, &["--json", "--workers", "2"]));
    assert_eq!(recovered["verification"]["recorded"], true);
    assert_eq!(
        recovered["verification"]["report"]["analysisAdmission"]["status"],
        "admitted"
    );
    assert_eq!(recovered["verification"]["report"]["verdict"], "WARN");
    let state: Value =
        serde_json::from_slice(&fs::read(root.join(".semctx/verification-state.json")).unwrap())
            .unwrap();
    assert_eq!(state["version"], 3);
    assert_eq!(state["verdict"], "WARN");
}

#[cfg(unix)]
#[test]
fn index_record_reports_partial_outcome_and_keeps_prior_baseline_on_post_rebuild_drift() {
    use std::os::unix::fs::PermissionsExt;

    let base = "export interface PartialContract {\n  id: number;\n}\n";
    let (_temp, root, binary) = setup_ts_repo(base);
    success(record_cli(&binary, &root, &["--json"]));

    let state_path = root.join(".semctx/verification-state.json");
    let prior_state = fs::read(&state_path).unwrap();

    fs::write(
        root.join("src/service.ts"),
        "export interface PartialContract {\n  id: number;\n  drifted: boolean;\n}\n",
    )
    .unwrap();

    let tools = tempfile::tempdir().unwrap();
    let prior_db = tools.path().join("prior-semctx.db");
    fs::copy(root.join(".semctx/semctx.db"), &prior_db).unwrap();
    let mut git_path = std::env::var_os("PATH").unwrap_or_default();
    if let Some(real_dir) = std::process::Command::new("which")
        .arg("git")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let shim = tools.path().join("git");
        let triggered = tools.path().join("triggered");
        let db_path = root.join(".semctx/semctx.db");
        let target_file = root.join("src/service.ts");
        let script = format!(
            "#!/bin/sh\nset -eu\n\"{real_dir}\" \"$@\"\nstatus=$?\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"--relative\" ] && [ ! -f \"{}\" ] && ! cmp -s \"{}\" \"{}\"; then\n    : > \"{}\"\n    printf '\\nexport const lateDrift = true;\\n' >> \"{}\"\n    break\n  fi\ndone\nexit $status\n",
            triggered.display(),
            prior_db.display(),
            db_path.display(),
            triggered.display(),
            target_file.display()
        );
        fs::write(&shim, script).unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        let mut combined = std::ffi::OsString::from(tools.path().as_os_str());
        combined.push(":");
        combined.push(&git_path);
        git_path = combined;
    }

    let partial = Command::new(&binary)
        .current_dir(&root)
        .env("PATH", git_path)
        .args(["index", "--record", "--json", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(partial.status.code(), Some(1), "{partial:?}");
    let stderr = String::from_utf8_lossy(&partial.stderr);
    assert!(
        stderr.contains("index rebuilt but evidence was not recorded"),
        "{partial:?}"
    );
    let stdout_json: Value = serde_json::from_slice(&partial.stdout).unwrap();
    assert_eq!(stdout_json["indexRebuilt"], true);
    assert_eq!(stdout_json["evidenceRecorded"], false);
    assert!(stdout_json["cause"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(fs::read(&state_path).unwrap(), prior_state);
}
