#![cfg(all(feature = "native-only", any(unix, windows)))]

use semctx_index_snapshot::{decode_index_facts, read_checkpointed_index_health_snapshot};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[path = "index_repository/control_graph.rs"]
mod control_graph;
#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
#[path = "index_repository/reconcile_sql.rs"]
mod reconcile_sql;
#[path = "index_repository/record.rs"]
mod record;
#[path = "index_repository/semantic_check.rs"]
mod semantic_check;
#[path = "index_repository/verify.rs"]
mod verify;

fn executable(directory: &Path, name: &str) -> PathBuf {
    directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn index(binary: &Path, root: &Path) -> Output {
    Command::new(binary)
        .current_dir(root)
        .args(["index", "--json", "--workers", "1", "--root"])
        .arg(root)
        .output()
        .unwrap()
}

fn repository() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let payload = temp.path().join("payload");
    let root = temp.path().join("repository");
    fs::create_dir(&payload).unwrap();
    fs::create_dir_all(root.join(".semctx/semantic")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        include_str!("../../../packages/core/src/config-defaults-v1.json"),
    )
    .unwrap();
    fs::write(
        root.join("src/payment.ts"),
        "export interface Payment { amount: number }\n",
    )
    .unwrap();
    fs::write(
        root.join(".semctx/semantic/goals.sem"),
        "goal goal.fixture.payments\n  statement: Keep payment contracts\n",
    )
    .unwrap();
    let binary = executable(&payload, "semctx");
    fs::copy(env!("CARGO_BIN_EXE_semctx"), &binary).unwrap();
    for (source, output) in [
        (
            "packages/app-services/src/native-analysis.ts",
            "native-analysis.js",
        ),
        (
            "packages/ts-analyzer/src/index-worker.ts",
            "semctx-index-worker.js",
        ),
    ] {
        let bundled = Command::new("bun")
            .current_dir(&payload)
            .args(["build", "--target=bun", "--format=esm"])
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .join(source),
            )
            .arg("--outfile")
            .arg(payload.join(output))
            .output()
            .unwrap();
        assert!(
            bundled.status.success(),
            "{}",
            String::from_utf8_lossy(&bundled.stderr)
        );
    }
    let built = Command::new("bun")
        .current_dir(&payload)
        .args(["build", "--compile"])
        .arg(payload.join("native-analysis.js"))
        .arg(payload.join("semctx-index-worker.js"))
        .arg("--outfile")
        .arg(executable(&payload, "semctx-typescript-indexer"))
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    fs::remove_file(payload.join("native-analysis.js")).unwrap();
    fs::remove_file(payload.join("semctx-index-worker.js")).unwrap();
    (temp, root, binary)
}

#[test]
fn general_index_publishes_native_claims_and_replaces_them_without_git() {
    let (_temp, root, binary) = repository();
    let first = index(&binary, &root);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(first.stderr.is_empty());
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first["indexed"], true);
    assert_eq!(first["claimKinds"]["contract"], 1);
    assert!(first["freshnessSeal"]["headAtCapture"].is_null());
    assert!(first["freshnessSeal"]["workingDiffHash"].is_null());
    let snapshot = read_checkpointed_index_health_snapshot(&root).unwrap();
    let facts = decode_index_facts(snapshot).unwrap();
    assert!(
        facts["graph"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["name"] == "Payment")
    );
    assert_eq!(facts["claims"][0]["kind"], "contract");
    assert!(!root.join(".semctx/verification-state.json").exists());

    fs::write(
        root.join("src/payment.ts"),
        "export interface Refund { quantity: number }\n",
    )
    .unwrap();
    let second = index(&binary, &root);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_ne!(
        second["freshnessSeal"]["analysisInputHash"],
        first["freshnessSeal"]["analysisInputHash"]
    );
    let snapshot = read_checkpointed_index_health_snapshot(&root).unwrap();
    let facts = decode_index_facts(snapshot).unwrap();
    let names = facts["graph"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["name"].clone())
        .collect::<Vec<_>>();
    assert!(names.contains(&json!("Refund")));
    assert!(!names.contains(&json!("Payment")));
    assert!(!root.join(".semctx/verification-state.json").exists());
}

fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn status(binary: &Path, root: &Path, budgeted: bool, exit: i32) -> Value {
    let mut command = Command::new(binary);
    command.args(["status", "--json", "--root"]).arg(root);
    if budgeted {
        command.arg("--budget-ms=600000");
    }
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn mcp_call(binary: &Path, root: &Path, name: &str, mut arguments: Value) -> Value {
    arguments["repositoryRoot"] = json!(root);
    let mut child = Command::new(binary)
        .arg("--semctx-mcp-native-preview")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            sender
                .send(serde_json::from_str::<Value>(&line.unwrap()).unwrap())
                .unwrap();
        }
    });
    let mut stdin = child.stdin.take().unwrap();
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc":"2.0", "id":0, "method":"initialize", "params":{
            "protocolVersion":"2025-11-25", "capabilities":{},
            "clientInfo":{"name":"repository-index-test", "version":"1"}
        }})
    )
    .unwrap();
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(30)).unwrap()["id"],
        0
    );
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc":"2.0", "method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{
            "name": name, "arguments":arguments
        }})
    )
    .unwrap();
    let reply = receiver.recv_timeout(Duration::from_secs(90));
    drop(stdin);
    if reply.is_err() {
        child.kill().unwrap();
    }
    let output = child.wait_with_output().unwrap();
    reader.join().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "semctx MCP server ready (root: pin-on-first-request)\n"
    );
    let reply = reply.unwrap();
    assert_eq!(reply["id"], 1);
    reply["result"].clone()
}

fn mcp_status(binary: &Path, root: &Path) -> Value {
    mcp_call(
        binary,
        root,
        "semctx_control_status",
        json!({"budgetMs":60000}),
    )
}

#[test]
fn general_status_observes_the_current_repository_without_writing() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    let unavailable = status(&binary, &root, false, 3);
    assert_eq!(unavailable["verdict"], "UNSEALED");
    assert_eq!(unavailable["reasons"], json!(["GIT_STATE_UNAVAILABLE"]));
    assert_eq!(unavailable["canRunHighRiskControl"], false);
    assert!(unavailable["freshnessSeal"]["headAtCapture"].is_null());
    let mcp = mcp_status(&binary, &root);
    assert_ne!(mcp["isError"], true, "{mcp}");
    assert_eq!(mcp["structuredContent"], unavailable);
    assert_eq!(
        serde_json::from_str::<Value>(mcp["content"][0]["text"].as_str().unwrap()).unwrap(),
        unavailable
    );
    assert_eq!(fs::read(&database).unwrap(), installed);

    initialize_git(&root);
    git(
        &root,
        &[
            "add",
            "-f",
            "src",
            ".semctx/config.json",
            ".semctx/semantic",
        ],
    );
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "Initial",
        ],
    );
    let indexed = success(index(&binary, &root));
    let installed = fs::read(&database).unwrap();
    let fresh = status(&binary, &root, false, 0);
    assert_eq!(fresh["verdict"], "FRESH");
    assert_eq!(fresh["reasons"], json!([]));
    assert_eq!(fresh["freshnessSeal"], indexed["freshnessSeal"]);
    assert_eq!(status(&binary, &root, true, 0), fresh);
    assert_eq!(mcp_status(&binary, &root)["structuredContent"], fresh);
    let authority = mcp_call(
        &binary,
        &root,
        "semctx_control_authority",
        json!({"requiredAltitude":1}),
    );
    assert_ne!(authority["isError"], true, "{authority}");
    assert_eq!(authority["structuredContent"]["kind"], "altitude_authority");
    assert_eq!(
        authority["structuredContent"]["freshness"]["verdict"],
        "FRESH"
    );
    assert_eq!(
        authority["structuredContent"]["allowsAutonomousWrite"],
        true
    );
    assert_eq!(fs::read(&database).unwrap(), installed);

    fs::write(
        root.join("src/payment.ts"),
        "export interface Refund { quantity: number }\n",
    )
    .unwrap();
    let stale = status(&binary, &root, false, 3);
    assert_eq!(stale["verdict"], "STALE");
    assert_eq!(
        stale["reasons"],
        json!(["ANALYSIS_INPUT_MISMATCH", "WORKING_DIFF_MISMATCH"])
    );
    assert_eq!(stale["canRunHighRiskControl"], false);
    assert_eq!(mcp_status(&binary, &root)["structuredContent"], stale);
    let authority = mcp_call(
        &binary,
        &root,
        "semctx_control_authority",
        json!({"requiredAltitude":1}),
    );
    assert_eq!(
        authority["structuredContent"]["freshness"]["verdict"],
        "STALE"
    );
    assert_eq!(
        authority["structuredContent"]["allowsAutonomousWrite"],
        false
    );
    assert_eq!(fs::read(&database).unwrap(), installed);
    success(index(&binary, &root));
    let dirty = status(&binary, &root, false, 0);
    assert_eq!(dirty["verdict"], "DIRTY_KNOWN");
    assert_eq!(dirty["reasons"], json!(["WORKING_TREE_DIRTY"]));
    assert_eq!(dirty["canRunHighRiskControl"], true);
    assert!(!root.join(".semctx/verification-state.json").exists());
    for sidecar in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
        assert!(!root.join(".semctx").join(sidecar).exists());
    }
}

#[test]
fn general_index_health_keeps_coverage_freshness_and_binding_separate() {
    let (_temp, root, binary) = repository();
    initialize_git(&root);
    git(
        &root,
        &[
            "add",
            "-f",
            "src",
            ".semctx/config.json",
            ".semctx/semantic",
        ],
    );
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "Initial",
        ],
    );
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    let read = |exit| {
        let output = Command::new(&binary)
            .current_dir(&root)
            .args(["index-health", "--json", "--root"])
            .arg(&root)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(exit),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !output.stdout.is_empty(),
            "index-health did not produce its report: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let fresh = read(2);
    assert_eq!(fresh["kind"], "index_health");
    assert_eq!(fresh["binding"]["status"], "valid");
    assert_eq!(fresh["freshness"]["verdict"], "FRESH");
    assert_eq!(
        fresh["coverage"],
        json!({"status":"partial", "candidates":1, "selected":1, "excluded":0, "analyzed":1, "disabled":0, "unsupported":0, "failed":0})
    );
    assert_eq!(
        fresh["reasonSummary"],
        json!(["NEGATIVE_COMPLETENESS_MISSING"])
    );
    assert_eq!(fresh["candidates"][0]["path"], "src/payment.ts");
    let decisions = fresh["evaluations"]["decisions"].as_array().unwrap();
    assert!(!decisions.is_empty());
    for decision in decisions {
        assert_eq!(
            decision["gates"],
            json!({"discoveryAndScope":"passed", "bindingAndIntegrity":"passed", "currentFreshness":"passed", "capabilityMatch":"passed", "negativeCompleteness":"failed", "taskRelativeAuthority":"passed"})
        );
    }
    let mcp = mcp_call(
        &binary,
        &root,
        "semctx_index_health",
        json!({"budgetMs":600000}),
    );
    assert_ne!(mcp["isError"], true, "{mcp}");
    assert_eq!(mcp["structuredContent"]["coverage"], fresh["coverage"]);
    assert_eq!(mcp["structuredContent"]["freshness"], fresh["freshness"]);
    assert_eq!(fs::read(&database).unwrap(), installed);
    let projected = Command::new(&binary)
        .current_dir(&root)
        .args([
            "index-health",
            "--json",
            "--section",
            "evaluations",
            "--limit",
            "1",
            "--root",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(projected.status.code(), Some(2));
    let projected: Value = serde_json::from_slice(&projected.stdout).unwrap();
    assert_eq!(projected["page"]["returned"], 1);
    assert_eq!(projected["page"]["items"][0], decisions[0]);
    let mcp = mcp_call(
        &binary,
        &root,
        "semctx_index_health",
        json!({"section":"evaluations", "limit":1, "budgetMs":600000}),
    );
    assert_eq!(mcp["structuredContent"], projected);
    let cursor = projected["page"]["nextCursor"].as_str().unwrap();
    let next = Command::new(&binary)
        .current_dir(&root)
        .args([
            "index-health",
            "--json",
            "--section",
            "evaluations",
            "--limit",
            "1",
            "--cursor",
            cursor,
            "--root",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(next.status.code(), Some(2));
    let next: Value = serde_json::from_slice(&next.stdout).unwrap();
    assert_eq!(next["page"]["offset"], 1);
    assert_eq!(next["page"]["items"][0], decisions[1]);
    let invalid_cursor = Command::new(&binary)
        .current_dir(&root)
        .args([
            "index-health",
            "--json",
            "--section",
            "evaluations",
            "--cursor",
            "invalid",
            "--root",
        ])
        .arg(&root)
        .output()
        .unwrap();
    refuses(invalid_cursor, "INDEX_HEALTH_CURSOR_INVALID");
    fs::write(
        root.join("src/payment.ts"),
        "export interface Payment { amount: number; currency: string }\n",
    )
    .unwrap();
    let stale = read(3);
    assert_eq!(stale["binding"]["status"], "valid");
    assert_eq!(stale["freshness"]["verdict"], "STALE");
    assert_eq!(stale["coverage"]["status"], "insufficient");
    assert_eq!(
        stale["reasonSummary"],
        json!(["CURRENT_STATE_STALE", "NEGATIVE_COMPLETENESS_MISSING"])
    );
    assert_eq!(fs::read(&database).unwrap(), installed);
}

fn health(binary: &Path, root: &Path, exit: i32) -> Value {
    let output = Command::new(binary)
        .current_dir(root)
        .args(["index-health", "--json", "--root"])
        .arg(root)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(exit),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn edit_bound_plane(root: &Path, edit: impl FnOnce(&mut Value)) {
    replace_index_with_edit(root, |snapshot| {
        let metadata = &mut snapshot["metadata"];
        let mut plane: Value =
            serde_json::from_str(metadata["plane_a_index_snapshot_v1"].as_str().unwrap()).unwrap();
        edit(&mut plane);
        plane["sidecarDigest"] =
            json!(semctx_canonical::digest_canonical(&plane["sidecar"]).unwrap());
        plane["workspaceDigest"] =
            json!(semctx_canonical::digest_canonical(&plane["workspace"]).unwrap());
        let mut control: Value =
            serde_json::from_str(metadata["control_index_snapshot_v1"].as_str().unwrap()).unwrap();
        control["planeAIndexSnapshotHash"] =
            json!(semctx_canonical::digest_canonical(&plane).unwrap());
        metadata["control_index_snapshot_v1"] = json!(control.to_string());
        metadata["plane_a_index_snapshot_v1"] = json!(plane.to_string());
    });
}

#[test]
fn general_health_evaluates_terminal_outcomes_capabilities_and_ambiguous_scopes() {
    let (_temp, root, binary) = repository();
    initialize_git(&root);
    git(
        &root,
        &[
            "add",
            "-f",
            "src",
            ".semctx/config.json",
            ".semctx/semantic",
        ],
    );
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "Initial",
        ],
    );
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    edit_bound_plane(&root, |plane| {
        for profile in plane["sidecar"]["capabilityProfiles"]
            .as_array_mut()
            .unwrap()
        {
            profile["negativeEvidenceEligible"] = json!(true);
        }
    });
    let complete = health(&binary, &root, 0);
    assert_eq!(complete["coverage"]["status"], "complete");
    assert_eq!(complete["reasonSummary"], json!([]));
    assert!(
        complete["evaluations"]["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|decision| decision["outcome"] == "PASS" && decision["admissible"] == true)
    );
    for (outcome, reason) in [
        ("disabled", "ANALYSIS_DISABLED"),
        ("unsupported", "LANGUAGE_UNSUPPORTED"),
        ("failed", "PRODUCER_FAILED"),
    ] {
        fs::write(&database, &installed).unwrap();
        edit_bound_plane(&root, |plane| {
            plane["sidecar"]["discoveryLedger"][0]["analysisOutcome"] = json!(outcome);
            plane["sidecar"]["producerResults"] = json!([]);
            plane["sidecar"]["factBatches"] = json!([]);
        });
        let report = health(&binary, &root, 3);
        assert_eq!(report["binding"]["status"], "valid");
        assert_eq!(report["freshness"]["verdict"], "FRESH");
        assert_eq!(report["coverage"][outcome], 1);
        assert_eq!(report["reasonSummary"], json!([reason]));
        let decision = &report["evaluations"]["decisions"][0];
        assert_eq!(decision["normalizedAnalysisOutcome"], outcome);
        assert_eq!(decision["gates"]["discoveryAndScope"], "failed");
        assert_eq!(decision["gates"]["bindingAndIntegrity"], "not_applicable");
    }
    fs::write(&database, &installed).unwrap();
    edit_bound_plane(&root, |plane| {
        plane["workspace"]["diagnostics"] = json!([{"code":"AMBIGUOUS_LAYOUT", "message":"Ambiguous source roots", "roots":["src", ".", "src"], "evidence":[]}]);
    });
    let report = health(&binary, &root, 3);
    assert_eq!(
        report["reasonSummary"],
        json!(["AMBIGUOUS_LAYOUT", "NEGATIVE_COMPLETENESS_MISSING"])
    );
    let decision = &report["evaluations"]["decisions"][0];
    assert_eq!(decision["decisionKind"], "pre_subject");
    assert!(decision.get("scope").is_none());
    assert_eq!(
        decision["reasons"][0]["details"][0]["actual"],
        json!([".", "src"])
    );
    fs::write(&database, &installed).unwrap();
    edit_bound_plane(&root, |plane| {
        for profile in plane["sidecar"]["capabilityProfiles"]
            .as_array_mut()
            .unwrap()
        {
            profile["producerConfigurationDigest"] = json!(format!("sha256:{}", "0".repeat(64)));
        }
    });
    let report = health(&binary, &root, 3);
    assert_eq!(
        report["reasonSummary"],
        json!(["CONFIG_DIGEST_MISMATCH", "NEGATIVE_COMPLETENESS_MISSING"])
    );
    assert_eq!(
        report["evaluations"]["decisions"][0]["gates"]["capabilityMatch"],
        "failed"
    );
    fs::write(&database, &installed).unwrap();
    edit_bound_plane(&root, |plane| {
        let batch = plane["sidecar"]["factBatches"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|batch| batch["scope"]["language"] == "typescript")
            .unwrap();
        batch["factKinds"] = json!([]);
    });
    let report = health(&binary, &root, 3);
    assert_eq!(
        report["reasonSummary"],
        json!(["PRODUCER_FAILED", "NEGATIVE_COMPLETENESS_MISSING"])
    );
    assert_eq!(
        report["evaluations"]["decisions"][0]["reasons"][0]["details"],
        json!([{"coordinate":"factBatchCardinality", "expected":1, "actual":0}])
    );
}

#[test]
fn general_health_refuses_malformed_bound_snapshots_without_rewriting_them() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    for edit in [
        |plane: &mut Value| {
            plane["sidecar"]["discoveryLedger"][0]["analysisOutcome"] = json!("not_applicable");
        },
        |plane: &mut Value| {
            plane["sidecar"]["producerResults"] = json!([]);
        },
        |plane: &mut Value| {
            plane["sidecar"]["factBatches"][0]["facts"][0]["kind"] = json!("unknown_kind");
        },
        |plane: &mut Value| {
            plane["workspace"]["nodes"] = json!(null);
        },
    ] {
        fs::write(&database, &installed).unwrap();
        edit_bound_plane(&root, edit);
        let before = fs::read(&database).unwrap();
        let report = health(&binary, &root, 3);
        assert_eq!(report["binding"]["status"], "invalid", "{report}");
        assert_eq!(report["candidates"], json!([]));
        assert_eq!(
            report["reasonSummary"],
            json!(["BINDING_INVALID", "CURRENT_STATE_UNSEALED"])
        );
        assert_eq!(fs::read(&database).unwrap(), before);
    }
    fs::write(&database, &installed).unwrap();
    let unsealed = health(&binary, &root, 3);
    assert_eq!(unsealed["binding"]["status"], "valid");
    assert_eq!(unsealed["freshness"]["verdict"], "UNSEALED");
    fs::remove_file(executable(
        binary.parent().unwrap(),
        "semctx-typescript-indexer",
    ))
    .unwrap();
    let mcp = mcp_call(
        &binary,
        &root,
        "semctx_index_health",
        json!({"budgetMs":600000}),
    );
    assert_eq!(mcp["isError"], true);
    assert_eq!(
        serde_json::from_str::<Value>(mcp["content"][0]["text"].as_str().unwrap()).unwrap(),
        json!({"code":"INVALID_TASK_INPUT", "error":"Tool input is invalid"})
    );
    assert!(mcp.get("structuredContent").is_none());
    assert_eq!(fs::read(&database).unwrap(), installed);
}

#[test]
fn general_health_rejects_truncated_control_and_forged_unresolved_references() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    replace_index_with_edit(&root, |snapshot| {
        let mut control: Value = serde_json::from_str(
            snapshot["metadata"]["control_index_snapshot_v1"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        control.as_object_mut().unwrap().remove("repositoryRoot");
        snapshot["metadata"]["control_index_snapshot_v1"] = json!(control.to_string());
    });
    let report = health(&binary, &root, 3);
    assert_eq!(report["binding"]["status"], "invalid");
    assert_eq!(report["candidates"], json!([]));
    fs::write(&database, &installed).unwrap();
    replace_index_with_edit(&root, |snapshot| {
        let metadata = &mut snapshot["metadata"];
        let mut registry: Value = serde_json::from_str(
            metadata["plane_a_unresolved_reference_index_v1"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        registry["references"] = json!([{}]);
        registry["indexHash"] =
            json!(semctx_canonical::digest_canonical(&registry["references"]).unwrap());
        let mut plane: Value =
            serde_json::from_str(metadata["plane_a_index_snapshot_v1"].as_str().unwrap()).unwrap();
        plane["unresolvedReferenceIndexHash"] = registry["indexHash"].clone();
        let mut control: Value =
            serde_json::from_str(metadata["control_index_snapshot_v1"].as_str().unwrap()).unwrap();
        control["planeAIndexSnapshotHash"] =
            json!(semctx_canonical::digest_canonical(&plane).unwrap());
        metadata["control_index_snapshot_v1"] = json!(control.to_string());
        metadata["plane_a_index_snapshot_v1"] = json!(plane.to_string());
        metadata["plane_a_unresolved_reference_index_v1"] = json!(registry.to_string());
    });
    let report = health(&binary, &root, 3);
    assert_eq!(report["binding"]["status"], "invalid");
    assert!(
        report["reasonSummary"]
            .as_array()
            .unwrap()
            .contains(&json!("BINDING_INVALID"))
    );
}

#[test]
fn empty_general_coverage_does_not_make_unsealed_freshness_succeed() {
    let (_temp, root, binary) = repository();
    fs::remove_file(root.join("src/payment.ts")).unwrap();
    success(index(&binary, &root));
    let report = health(&binary, &root, 3);
    assert_eq!(report["coverage"]["status"], "complete");
    assert_eq!(report["coverage"]["candidates"], 0);
    assert_eq!(report["freshness"]["verdict"], "UNSEALED");
    assert_eq!(report["binding"]["status"], "valid");
}

#[test]
fn status_refuses_an_index_replaced_during_capture() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    mutate_after_response(&binary, &database, "concurrently replaced index", 1, true);
    let output = Command::new(&binary)
        .args(["status", "--json", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    refuses(output, "GIT_ERROR");
    assert_eq!(
        fs::read_to_string(database).unwrap(),
        "concurrently replaced index"
    );
}

fn replace_index_with_edit(root: &Path, edit: impl FnOnce(&mut Value)) {
    let database = root.join(".semctx/semctx.db");
    let generation = semctx_index_write::capture_store_generation(&database).unwrap();
    let mut snapshot = semctx_index_snapshot::decode_repository_facts(
        read_checkpointed_index_health_snapshot(root).unwrap(),
    )
    .unwrap();
    snapshot["metadata"] = json!(generation.metadata());
    edit(&mut snapshot);
    fs::remove_file(&database).unwrap();
    semctx_index_write::write_initial_index(&database, &serde_json::from_value(snapshot).unwrap())
        .unwrap();
}

#[test]
fn status_never_authorizes_malformed_persisted_records() {
    let (_temp, root, binary) = repository();
    for key in [
        "control_index_snapshot_v1",
        "plane_a_index_snapshot_v1",
        "plane_a_unresolved_reference_index_v1",
        "control_observed_hunks_v1",
        "control_attestation_index_v1",
    ] {
        success(index(&binary, &root));
        replace_index_with_edit(&root, |snapshot| snapshot["metadata"][key] = json!("{}"));
        let database = root.join(".semctx/semctx.db");
        let prior = fs::read(&database).unwrap();
        let report = status(&binary, &root, false, 3);
        assert_eq!(
            report["reasons"],
            json!(["INDEX_SNAPSHOT_INVALID"]),
            "{key}: {report}"
        );
        assert_eq!(report["canRunHighRiskControl"], false);
        assert!(report["freshnessSeal"].is_null());
        assert_eq!(mcp_status(&binary, &root)["structuredContent"], report);
        assert_eq!(fs::read(&database).unwrap(), prior);
        fs::remove_file(database).unwrap();
    }
    success(index(&binary, &root));
    replace_index_with_edit(&root, |snapshot| {
        snapshot["graph"]["nodes"][0]["kind"] = json!("unknown_kind")
    });
    let report = status(&binary, &root, false, 3);
    assert_eq!(report["reasons"], json!(["INDEX_SNAPSHOT_INVALID"]));
}

#[test]
fn status_preserves_invalid_authored_model_and_lifecycle_inputs() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let installed = fs::read(root.join(".semctx/semctx.db")).unwrap();
    fs::create_dir(root.join(".semctx/working")).unwrap();
    for (path, contents, reason) in [
        (
            ".semctx/semantic/duplicate.sem",
            "goal goal.fixture.payments\n  statement: Duplicate\n",
            "SEMANTIC_MODEL_INVALID",
        ),
        (
            ".semctx/working/active-change.sem",
            "change change.unknown\n  statement: Unknown pointer\n",
            "SEMANTIC_LIFECYCLE_INVALID",
        ),
        (
            ".semctx/working/active-change.sem",
            "change\n  statement: Missing identifier\n",
            "SEMANTIC_LIFECYCLE_INVALID",
        ),
        (
            ".semctx/verification-state.json",
            "{}",
            "SEMANTIC_LIFECYCLE_INVALID",
        ),
    ] {
        fs::write(root.join(path), contents).unwrap();
        let output = Command::new(&binary)
            .args(["status", "--json", "--root"])
            .arg(&root)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["reasons"], json!([reason]));
        assert_eq!(report["canRunHighRiskControl"], false);
        assert!(report["freshnessSeal"].is_null());
        if path.ends_with("verification-state.json") {
            assert_eq!(
                report["explanation"][0]["code"],
                "EVIDENCE_BASELINE_INVALID"
            );
            assert!(report["explanation"][0]["remedy"].is_null());
        }
        if path.ends_with("active-change.sem") {
            assert_eq!(
                report["explanation"][0]["code"],
                "ACTIVE_CHANGE_POINTER_INVALID"
            );
        }
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), contents);
        assert_eq!(mcp_status(&binary, &root)["structuredContent"], report);
        assert_eq!(fs::read(root.join(".semctx/semctx.db")).unwrap(), installed);
        fs::remove_file(root.join(path)).unwrap();
    }
}

#[test]
fn status_reports_an_unavailable_indexer_without_modifying_the_index() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    fs::remove_file(executable(
        binary.parent().unwrap(),
        "semctx-typescript-indexer",
    ))
    .unwrap();
    let output = Command::new(&binary)
        .args(["status", "--json", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    refuses(output, "INVALID_TASK_INPUT");
    let mcp = mcp_status(&binary, &root);
    assert_eq!(mcp["isError"], true);
    assert!(mcp.get("structuredContent").is_none());
    assert_eq!(
        serde_json::from_str::<Value>(mcp["content"][0]["text"].as_str().unwrap()).unwrap(),
        json!({"code":"INVALID_TASK_INPUT", "error":"Tool input is invalid"})
    );
    assert_eq!(
        mcp_call(
            &binary,
            &root,
            "semctx_control_authority",
            json!({"requiredAltitude":1})
        ),
        mcp
    );
    assert_eq!(fs::read(database).unwrap(), installed);
}

#[test]
fn impact_range_refuses_a_moved_base_even_when_the_patch_is_unchanged() {
    let (_temp, root, binary) = repository();
    fs::remove_file(root.join(".semctx/semantic/goals.sem")).unwrap();
    fs::remove_dir(root.join(".semctx/semantic")).unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    initialize_git(&root);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "first base"]);
    let revision = |name| {
        let output = Command::new("git")
            .current_dir(&root)
            .args(["rev-parse", "--verify", name])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let first = revision("HEAD");
    git(&root, &["commit", "--allow-empty", "-qm", "second base"]);
    git(&root, &["tag", "impact-base"]);
    let second = revision("impact-base");
    assert_ne!(first, second);
    assert_eq!(revision("HEAD^{tree}"), revision("HEAD^^{tree}"));
    fs::write(
        root.join("src/payment.ts"),
        "export interface Payment { amount: number; tax: number }\n",
    )
    .unwrap();
    git(&root, &["commit", "-qam", "extend interface"]);
    success(index(&binary, &root));
    let impact = || {
        Command::new(&binary)
            .current_dir(&root)
            .args(["impact", "diff", "--base", "impact-base", "--json"])
            .output()
            .unwrap()
    };
    let initial = success(impact());
    assert_eq!(initial["subject"]["mergeBaseOid"], second);
    assert_eq!(initial["analysis"]["binding"]["status"], "bound");
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    mutate_after_response(
        &binary,
        &root.join(".git/refs/tags/impact-base"),
        &format!("{first}\n"),
        1,
        true,
    );
    let output = impact();
    assert_eq!(revision("impact-base"), first);
    assert_eq!(output.status.code(), Some(2));
    refuses(output, "outside native preview scope");
    assert_eq!(fs::read(database).unwrap(), installed);
}

#[test]
fn status_refuses_source_drift_between_captures() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    mutate_after_response(
        &binary,
        &root.join("src/payment.ts"),
        "export interface Refund { quantity: number }\n",
        1,
        true,
    );
    let output = Command::new(&binary)
        .args(["status", "--json", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    refuses(output, "GIT_ERROR");
    fs::write(
        root.join("src/payment.ts"),
        "export interface Payment { amount: number }\n",
    )
    .unwrap();
    fs::remove_file(binary.parent().unwrap().join("extraction-count")).unwrap();
    let mcp = mcp_status(&binary, &root);
    assert_eq!(mcp["isError"], true);
    assert!(mcp.get("structuredContent").is_none());
    assert_eq!(
        serde_json::from_str::<Value>(mcp["content"][0]["text"].as_str().unwrap()).unwrap(),
        json!({"code":"GIT_ERROR", "error":"Repository Git state is unavailable"})
    );
    assert_eq!(fs::read(database).unwrap(), installed);
}

#[test]
fn status_reports_an_unavailable_store_schema_as_unsealed() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    replace_index_with_edit(&root, |snapshot| {
        snapshot["metadata"]["schema_version"] = json!("not-a-number")
    });
    let report = status(&binary, &root, false, 3);
    assert_eq!(report["reasons"], json!(["STORE_SCHEMA_UNAVAILABLE"]));
    assert_eq!(report["canRunHighRiskControl"], false);
    assert!(report["freshnessSeal"].is_null());
    assert_eq!(mcp_status(&binary, &root)["structuredContent"], report);
}

#[test]
fn mcp_status_exposes_only_catalogued_configuration_and_store_errors() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    let config = root.join(".semctx/config.json");
    let configured = fs::read(&config).unwrap();
    for (path, contents, code, message) in [
        (
            &config,
            "{private-config",
            "CONFIG_INVALID",
            "Semctx configuration is invalid",
        ),
        (
            &database,
            "private-database",
            "STORE_ERROR",
            "Repository state is unavailable",
        ),
    ] {
        fs::write(path, contents).unwrap();
        let mcp = mcp_status(&binary, &root);
        assert_eq!(mcp["isError"], true);
        assert!(mcp.get("structuredContent").is_none());
        assert_eq!(
            serde_json::from_str::<Value>(mcp["content"][0]["text"].as_str().unwrap()).unwrap(),
            json!({"code":code, "error":message})
        );
        assert_eq!(fs::read_to_string(path).unwrap(), contents);
        fs::write(&config, &configured).unwrap();
        fs::write(&database, &installed).unwrap();
    }
    fs::remove_file(&config).unwrap();
    let mcp = mcp_status(&binary, &root);
    assert_ne!(mcp["isError"], true, "{mcp}");
    assert_eq!(mcp["structuredContent"]["verdict"], "UNSEALED");
    assert_eq!(
        mcp["structuredContent"]["reasons"],
        json!(["REPOSITORY_NOT_INITIALIZED"])
    );
    assert_eq!(mcp["structuredContent"]["canRunHighRiskControl"], false);
    assert_eq!(
        mcp["structuredContent"]["explanation"][0]["remedy"],
        "semctx setup"
    );
    assert_eq!(mcp["structuredContent"], status(&binary, &root, false, 3));
    assert!(!config.exists());
    assert_eq!(fs::read(&database).unwrap(), installed);
}

fn refuses(output: Output, reason: &str) {
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn invalid_semantics_pointer_and_baseline_preserve_the_installed_index() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    let duplicate = root.join(".semctx/semantic/café goals.sem");
    fs::write(
        &duplicate,
        "goal goal.fixture.payments\n  statement: Duplicate\n",
    )
    .unwrap();
    refuses(index(&binary, &root), "CONFIG_INVALID");
    assert_eq!(fs::read(&database).unwrap(), installed);
    fs::remove_file(duplicate).unwrap();

    let working = root.join(".semctx/working");
    fs::create_dir(&working).unwrap();
    fs::write(
        working.join("active-change.sem"),
        "change change.unknown\n  statement: Unknown pointer\n",
    )
    .unwrap();
    refuses(index(&binary, &root), "ACTIVE_CHANGE_POINTER_INVALID");
    assert_eq!(fs::read(&database).unwrap(), installed);
    fs::remove_file(working.join("active-change.sem")).unwrap();

    let baseline = root.join(".semctx/verification-state.json");
    fs::write(&baseline, "{}").unwrap();
    refuses(index(&binary, &root), "EVIDENCE_BASELINE_INVALID");
    assert_eq!(fs::read(&baseline).unwrap(), b"{}");
    assert_eq!(fs::read(&database).unwrap(), installed);
    let prior = json!({"version":1,"diffHash":format!("sha256:{}", "a".repeat(64)),"verdict":"BLOCK","recordedAt":"2026-12-07"}).to_string();
    fs::write(&baseline, &prior).unwrap();
    success(index(&binary, &root));
    assert_eq!(fs::read_to_string(&baseline).unwrap(), prior);
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.hooksPath=",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn initialize_git(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "core.autocrlf", "false"]);
}

#[test]
fn git_indexing_preserves_current_and_stale_verification_bytes() {
    let (_temp, root, binary) = repository();
    initialize_git(&root);
    git(&root, &["add", "src"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "Initial",
        ],
    );
    let first = success(index(&binary, &root));
    let git_state = semctx_index_publication::capture_index_git_state(&root).unwrap();
    assert_eq!(
        first["freshnessSeal"]["workingDiffHash"],
        json!(git_state.working_diff_hash)
    );
    assert_eq!(
        first["freshnessSeal"]["headAtCapture"],
        json!(git_state.head_commit)
    );
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    git(&root, &["add", ".gitignore"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "Ignore runtime files",
        ],
    );
    let mut baseline =
        semctx_verification_state_native::capture_verification_git_state(&root).unwrap();
    baseline["version"] = json!(3);
    baseline["verdict"] = json!("WARN");
    baseline["recordedAt"] = json!("2026-12-07T00:00:00Z");
    let prior = baseline.to_string();
    let path = root.join(".semctx/verification-state.json");
    fs::write(&path, &prior).unwrap();
    let current = index(&binary, &root);
    assert!(
        current.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&current.stderr)
    );
    success(current);
    assert_eq!(fs::read_to_string(&path).unwrap(), prior);
    fs::write(
        root.join("src/payment.ts"),
        "export interface Payment { amount: number; currency: string }\n",
    )
    .unwrap();
    let stale = index(&binary, &root);
    assert!(
        String::from_utf8_lossy(&stale.stderr)
            .contains("stale verification baseline was preserved"),
        "{stale:?}"
    );
    success(stale);
    assert_eq!(fs::read_to_string(&path).unwrap(), prior);
}

#[test]
fn qualified_rebuild_failure_keeps_the_build_incomplete_until_recovery() {
    let (_temp, root, binary) = repository();
    initialize_git(&root);
    let config_file = root.join(".semctx/config.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_file).unwrap()).unwrap();
    config["version"] = json!(2);
    config["selectionMode"] = json!("qualified-static-v1");
    config["analysisProfile"] = json!("public-monorepo-static-v1");
    config["include"] = json!(["**/*.ts", "**/*.sql", "**/*.mdx"]);
    config["languages"] =
        json!({"typescript":"on","javascript":"off","python":"off","sql":"on","markdown":"on"});
    fs::write(&config_file, config.to_string()).unwrap();
    fs::write(
        root.join("package.json"),
        "{\"name\":\"payments\",\"type\":\"module\"}\n",
    )
    .unwrap();
    fs::create_dir(root.join("migrations")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("migrations/001.sql"), "create table ledger (amount integer);\n-- @constraint stored-amount: Keep amounts integral\n").unwrap();
    fs::write(
        root.join("docs/source.mdx"),
        "---\ninvariants: [stored-amount]\n---\n# Source\n",
    )
    .unwrap();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let generation = semctx_index_write::capture_store_generation(&database).unwrap();
    assert_eq!(
        generation.metadata()["qualified_analysis_build_v1"],
        "complete"
    );
    let before = read_checkpointed_index_health_snapshot(&root).unwrap();
    for (kind, path) in [
        ("migration", "migrations/001.sql"),
        ("document", "docs/source.mdx"),
    ] {
        assert!(
            before
                .nodes
                .iter()
                .any(|node| node["kind"] == kind && node["file_path"] == path),
            "missing {kind} {path}"
        );
    }
    fs::write(root.join(".semctx/semantic/goals.sem"), "not-valid\n").unwrap();
    refuses(index(&binary, &root), "CONFIG_INVALID");
    let generation = semctx_index_write::capture_store_generation(&database).unwrap();
    assert_eq!(
        generation.metadata()["qualified_analysis_build_v1"],
        "incomplete"
    );
    let facts = read_checkpointed_index_health_snapshot(&root).unwrap();
    assert!(facts.claims.iter().any(|claim| claim["kind"] == "contract"));
    assert_eq!(facts.nodes, before.nodes);
    assert_eq!(facts.edges, before.edges);
    assert_eq!(facts.claims, before.claims);
    assert_eq!(facts.evidence, before.evidence);
    fs::write(
        root.join(".semctx/semantic/goals.sem"),
        "goal goal.fixture.payments\n  statement: Restored\n",
    )
    .unwrap();
    success(index(&binary, &root));
    let generation = semctx_index_write::capture_store_generation(&database).unwrap();
    assert_eq!(
        generation.metadata()["qualified_analysis_build_v1"],
        "complete"
    );
}

fn mutate_after_extraction(binary: &Path, path: &Path, contents: &str, after: usize) {
    mutate_after_response(binary, path, contents, after, false);
}

fn mutate_after_response(binary: &Path, path: &Path, contents: &str, after: usize, capture: bool) {
    let payload = binary.parent().unwrap();
    let indexer = executable(payload, "semctx-typescript-indexer");
    let real = executable(payload, "semctx-real-indexer");
    fs::rename(&indexer, &real).unwrap();
    let script = payload.join("mutating-indexer.ts");
    fs::write(&script, format!(r#"
const request = await Bun.stdin.json();
const child = Bun.spawn([{}], {{stdin:new Blob([JSON.stringify(request)]),stdout:"pipe",stderr:"pipe"}});
const [stdout, stderr, status] = await Promise.all([new Response(child.stdout).text(),new Response(child.stderr).text(),child.exited]);
if (status === 0 && (request.operation === "capture") === {}) {{
    const counter = Bun.file({});
    const count = (await counter.exists() ? Number(await counter.text()) : 0) + 1;
    await Bun.write(counter, String(count));
    if (count === {}) await Bun.write({}, {});
}}
process.stdout.write(stdout);
process.stderr.write(stderr);
process.exitCode = status;
"#, json!(real), capture, json!(payload.join("extraction-count")), after, json!(path), json!(contents))).unwrap();
    let built = Command::new("bun")
        .current_dir(payload)
        .args(["build", "--compile"])
        .arg(&script)
        .arg("--outfile")
        .arg(&indexer)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
}

#[test]
fn drift_of_analysis_workspace_discovery_or_semantics_never_replaces_the_index() {
    for (path, contents, reason) in [
        (
            "src/payment.ts",
            "export interface Refund { quantity: number }\n",
            "analysis inputs changed",
        ),
        (
            "package.json",
            "{\"name\":\"changed-workspace\"}\n",
            "workspace projection changed",
        ),
        (
            "src/excluded.js",
            "export const ignored = 1;\n",
            "analysis inputs changed",
        ),
        (
            ".semctx/semantic/goals.sem",
            "goal goal.fixture.payments\n  statement: Changed goal\n",
            "semantic or lifecycle inputs changed",
        ),
    ] {
        let (_temp, root, binary) = repository();
        if path == "package.json" {
            fs::write(root.join(path), "{\"name\":\"initial-workspace\"}\n").unwrap();
        }
        success(index(&binary, &root));
        let database = root.join(".semctx/semctx.db");
        let installed = fs::read(&database).unwrap();
        mutate_after_extraction(&binary, &root.join(path), contents, 1);
        let refused = index(&binary, &root);
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("GIT_ERROR"),
            "{}",
            String::from_utf8_lossy(&refused.stderr)
        );
        refuses(refused, reason);
        assert_eq!(fs::read(&database).unwrap(), installed, "{path}");
    }
}

#[test]
fn the_retained_executable_can_extract_independent_typescript_roots_in_parallel() {
    let (_temp, root, binary) = repository();
    fs::write(
        root.join("src/refund.ts"),
        "export interface Refund { quantity: number }\n",
    )
    .unwrap();
    let output = Command::new(&binary)
        .args(["index", "--json", "--workers", "2", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    let report = success(output);
    assert_eq!(report["claimKinds"]["contract"], 2);
    assert_eq!(report["parallelism"]["requested"], 2);
    assert_eq!(report["parallelism"]["used"], 2);
    assert_eq!(report["parallelism"]["mode"], "parallel");
}

#[test]
fn failure_of_the_final_git_capture_is_reported_as_git_error_without_writing() {
    let (_temp, root, binary) = repository();
    initialize_git(&root);
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let installed = fs::read(&database).unwrap();
    mutate_after_extraction(
        &binary,
        &root.join(".gitmodules"),
        "[submodule \"late\"]\n",
        2,
    );
    let refused = index(&binary, &root);
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("GIT_ERROR"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    refuses(
        refused,
        "Git submodules are unsupported by the freshness seal",
    );
    assert_eq!(fs::read(&database).unwrap(), installed);
}

#[test]
fn an_unavailable_retained_indexer_never_creates_a_database() {
    let (_temp, root, binary) = repository();
    fs::remove_file(executable(
        binary.parent().unwrap(),
        "semctx-typescript-indexer",
    ))
    .unwrap();
    refuses(
        index(&binary, &root),
        "unable to start TypeScript extractor",
    );
    assert!(!root.join(".semctx/semctx.db").exists());
}

#[test]
fn replacing_an_empty_store_keeps_existing_attestations_and_metadata() {
    let (_temp, root, binary) = repository();
    let mut entry = json!({
        "schemaVersion":1, "id":"attestation.payments", "obligation":"behavior_characterized",
        "subject":"Payment", "epistemicStatus":"test_observed",
        "references":[{"kind":"test","uri":"test:payments","nonLlm":true}],
        "commit":"a".repeat(40), "observedAt":"2026-12-01T00:00:00.000Z",
        "expiresAt":"2026-12-08T00:00:00.000Z",
    });
    let digest = semctx_canonical::digest_canonical(&entry).unwrap();
    entry["attestationDigest"] = json!(digest);
    let set_hash = semctx_canonical::digest_canonical(&json!([digest])).unwrap();
    let registry =
        json!({"schemaVersion":1,"entries":[entry],"attestationSetHash":set_hash}).to_string();
    let snapshot = json!({"graph":{"nodes":[],"edges":[]},"evidence":[],"claims":[],"metadata":{
        "control_attestation_index_v1": registry, "retained_metadata":"untouched",
    }});
    let database = root.join(".semctx/semctx.db");
    semctx_index_write::write_initial_index(&database, &serde_json::from_value(snapshot).unwrap())
        .unwrap();
    success(index(&binary, &root));
    let generation = semctx_index_write::capture_store_generation(&database).unwrap();
    assert_eq!(
        generation.metadata()["control_attestation_index_v1"],
        registry
    );
    assert_eq!(generation.metadata()["retained_metadata"], "untouched");
    let control: Value =
        serde_json::from_str(&generation.metadata()["control_index_snapshot_v1"]).unwrap();
    assert_eq!(control["attestationSetHash"], set_hash);
}

#[test]
fn staged_authored_markdown_is_indexed_without_rewriting_the_verification_baseline() {
    let (_temp, root, binary) = repository();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(root.join("README.md"), "# Before\n").unwrap();
    initialize_git(&root);
    git(&root, &["add", ".gitignore", "src", "README.md"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "Initial",
        ],
    );
    let mut baseline =
        semctx_verification_state_native::capture_verification_git_state(&root).unwrap();
    baseline["version"] = json!(3);
    baseline["verdict"] = json!("BLOCK");
    baseline["recordedAt"] = json!("2026-12-07T00:00:00.000Z");
    let prior = baseline.to_string();
    fs::write(root.join(".semctx/verification-state.json"), &prior).unwrap();
    fs::write(
        root.join("README.md"),
        "---\ncontradicts: [docs/guide.mdx#proof]\n---\n# Anchor intent\n",
    )
    .unwrap();
    git(&root, &["add", "README.md"]);
    let report = success(index(&binary, &root));
    assert!(report["nodes"].as_u64().unwrap() > 0);
    assert_eq!(
        fs::read_to_string(root.join(".semctx/verification-state.json")).unwrap(),
        prior
    );
    let facts =
        decode_index_facts(read_checkpointed_index_health_snapshot(&root).unwrap()).unwrap();
    assert!(
        facts["graph"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["kind"] == "document" && node["filePath"] == "README.md")
    );
}

#[test]
fn shared_invariant_evidence_is_merged_and_incompatible_fact_identity_is_refused() {
    let (_temp, root, binary) = repository();
    fs::create_dir(root.join("migrations")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("migrations/001_ledger.sql"), "create table ledger (amount integer);\n-- @constraint stored-amount: Keep amounts integral\n").unwrap();
    let before = success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    fs::write(
        root.join("docs/source.mdx"),
        "---\ninvariants: [stored-amount]\n---\n# Source\n",
    )
    .unwrap();
    let after = success(index(&binary, &root));
    assert_ne!(
        before["freshnessSeal"]["repositoryGraphHash"],
        after["freshnessSeal"]["repositoryGraphHash"]
    );
    let facts = read_checkpointed_index_health_snapshot(&root).unwrap();
    let invariants = facts
        .nodes
        .iter()
        .filter(|node| node["id"] == "inv:stored-amount")
        .collect::<Vec<_>>();
    assert_eq!(invariants.len(), 1);
    let evidence: Value =
        serde_json::from_str(invariants[0]["evidence"].as_str().unwrap()).unwrap();
    for path in ["docs/source.mdx", "migrations/001_ledger.sql"] {
        assert!(
            evidence
                .as_array()
                .unwrap()
                .iter()
                .any(|reference| reference["filePath"] == path)
        );
    }
    let installed = fs::read(&database).unwrap();
    fs::write(
        root.join("docs/first.md"),
        "---\ncapabilities: [Payment Flow]\n---\n# First\n",
    )
    .unwrap();
    fs::write(
        root.join("docs/second.md"),
        "---\ncapabilities: [Payment flow]\n---\n# Second\n",
    )
    .unwrap();
    let refused = index(&binary, &root);
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("cap:payment-flow"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    refuses(refused, "FACT_ID_CONFLICT");
    assert_eq!(fs::read(&database).unwrap(), installed);
}
