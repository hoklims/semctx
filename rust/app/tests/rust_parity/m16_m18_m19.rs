use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn run_cli(cwd: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(args)
        .current_dir(cwd)
        .env_remove("SEMCTX_ROOT")
        .env("NO_COLOR", "1")
        .output()
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("no-global"))
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_rust_fixture(root: &Path) {
    fs::create_dir_all(root.join(".semctx/semantic/changes")).unwrap();
    fs::create_dir_all(root.join(".semctx/working")).unwrap();
    fs::create_dir_all(root.join("domain/src")).unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"domain\", \"app\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    fs::write(
        root.join("domain/Cargo.toml"),
        "[package]\nname = \"domain\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        root.join("domain/src/lib.rs"),
        "pub mod reservation;\n",
    )
    .unwrap();
    fs::write(
        root.join("domain/src/reservation.rs"),
        "/// @invariant inv:confirmed-never-exceeds-capacity Confirmed never exceeds capacity.\npub struct Booking { pub capacity: usize, pub confirmed: usize }\npub fn confirm(booking: &mut Booking) -> bool {\n    if booking.capacity - booking.confirmed > 0 {\n        booking.confirmed += 1;\n        return true;\n    }\n    false\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\ndomain = { path = \"../domain\" }\n",
    )
    .unwrap();
    fs::write(
        root.join("app/src/main.rs"),
        "fn main() { let mut b = domain::reservation::Booking { capacity: 1, confirmed: 0 }; let _ = domain::reservation::confirm(&mut b); }\n",
    )
    .unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        json!({
            "version": 2,
            "selectionMode": "globs-v1",
            "include": ["**/*.rs"],
            "exclude": ["**/target/**"],
            "docsDirs": ["docs"],
            "migrationsDirs": [],
            "testGlobs": ["**/tests/**"],
            "semanticProvider": "none",
            "blockingRules": [],
            "languages": {"rust": "on"},
        })
        .to_string(),
    )
    .unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\ntarget/\n").unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    for (k, v) in [
        ("user.name", "Semctx Test"),
        ("user.email", "semctx-test@example.invalid"),
        ("commit.gpgsign", "false"),
    ] {
        git(root, &["config", k, v]);
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
}

fn write_rust_semantic_model(root: &Path, anchor: &str) {
    let semantic = root.join(".semctx/semantic");
    let working = root.join(".semctx/working");
    fs::write(
        semantic.join("invariants.sem"),
        format!(
            "invariant inv.rust-capacity\n  statement: Confirmed count never exceeds capacity\n  status: declared\n  provenance: author\n  link: {anchor}\n"
        ),
    )
    .unwrap();
    fs::write(
        semantic.join("unknowns.sem"),
        "unknown unknown.rust-outcome\n  statement: Runtime outcome not observed\n  status: declared\n  provenance: author\n",
    )
    .unwrap();
    fs::write(
        semantic.join("evidence.sem"),
        "evidence ev.rust-tested\n  statement: Unit test passed\n  status: tested\n  provenance: author\nevidence ev.rust-pending\n  statement: Integration test pending\n  status: declared\n  provenance: author\n",
    )
    .unwrap();
    let change = format!(
        "change change.rust-impact\n  statement: Check Rust impact\n  status: active\n  provenance: author\n  preserves: inv.rust-capacity\n  requires: ev.rust-tested\n  requires: ev.rust-pending\n  unknown: unknown.rust-outcome\n  link: {anchor}\n"
    );
    fs::write(semantic.join("changes/change.rust-impact.sem"), &change).unwrap();
    fs::write(working.join("active-change.sem"), &change).unwrap();
}

fn seed_rust_index_db(root: &Path, head: &str, fresh_seal_hash: &str) -> String {
    let db_path = root.join(".semctx/semctx.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS nodes (id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS edges (id TEXT PRIMARY KEY, kind TEXT NOT NULL, from_id TEXT NOT NULL, to_id TEXT NOT NULL, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS evidence (id TEXT PRIMARY KEY, source_kind TEXT NOT NULL, file_path TEXT NOT NULL, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS claims (id TEXT PRIMARY KEY, kind TEXT NOT NULL, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )
    .unwrap();
    let node_id = "sym:function:domain/src/reservation.rs:confirm";
    let node_data = json!({
        "id": node_id,
        "kind": "function",
        "name": "confirm",
        "evidence": [{
            "id": "ev:code:domain/src/reservation.rs:3:9",
            "sourceKind": "code",
            "filePath": "domain/src/reservation.rs",
            "startLine": 3,
            "endLine": 9,
        }],
        "metadata": {"language": "rust", "exported": true},
    });
    conn.execute(
        "INSERT OR REPLACE INTO nodes (id, kind, name, data) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![node_id, "function", "confirm", node_data.to_string()],
    )
    .unwrap();
    let ev_data = json!({
        "id": "ev:code:domain/src/reservation.rs:3:9",
        "sourceKind": "code",
        "filePath": "domain/src/reservation.rs",
        "startLine": 3,
        "endLine": 9,
    });
    conn.execute(
        "INSERT OR REPLACE INTO evidence (id, source_kind, file_path, data) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![
            "ev:code:domain/src/reservation.rs:3:9",
            "code",
            "domain/src/reservation.rs",
            ev_data.to_string()
        ],
    )
    .unwrap();
    let snapshot = json!({
        "schemaVersion": 2,
        "headCommit": head,
        "capturedAt": "2026-10-17T10:00:00.000Z",
        "freshnessSealHash": fresh_seal_hash,
        "workingDiffHash": format!("sha256:{}", "a".repeat(64)),
        "semanticModelHash": format!("sha256:{}", "b".repeat(64)),
        "analysisInputHash": format!("sha256:{}", "c".repeat(64)),
        "repositoryGraphHash": format!("sha256:{}", "d".repeat(64)),
        "toolVersion": "semctx@0.5.0",
        "storeSchemaVersion": 2,
        "attestationSetHash": Value::Null,
    });
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('control_index_snapshot_v1', ?1)",
        rusqlite::params![snapshot.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_version', '2')",
        [],
    )
    .unwrap();
    node_id.to_owned()
}

fn mcp_read_only(root: &Path, op: &str, arguments: &Value) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["--semctx-mcp-read-only", op])
        .arg(root)
        .arg(arguments.to_string())
        .current_dir(root)
        .env_remove("SEMCTX_ROOT")
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "op={op} stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "op={op} stdout not json ({err}): {:?}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

#[test]
fn m18_semantic_handoff_and_resume_preserve_rust_anchors_unknowns_and_proof_split() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_rust_fixture(root);
    let anchor = "sym:function:domain/src/reservation.rs:confirm";
    write_rust_semantic_model(root, anchor);

    let handoff_out = run_cli(root, &["semantic", "handoff", "--note", "rust-m18", "--json"]).unwrap();
    assert_eq!(handoff_out.status.code(), Some(0), "{handoff_out:?}");
    let handoff: Value = serde_json::from_slice(&handoff_out.stdout).unwrap();
    assert_eq!(handoff["activeChangeId"], "change.rust-impact");
    assert_eq!(handoff["exploredLinks"], json!([anchor]));
    assert_eq!(handoff["openUnknowns"], json!(["unknown.rust-outcome"]));
    assert_eq!(handoff["touchedInvariants"], json!(["inv.rust-capacity"]));
    assert_eq!(handoff["proofsObtained"], json!(["ev.rust-tested"]));
    assert_eq!(handoff["pendingProofs"], json!(["ev.rust-pending"]));
    assert_eq!(handoff["note"], "rust-m18");

    let resume_out = run_cli(root, &["semantic", "resume", "--json"]).unwrap();
    assert_eq!(resume_out.status.code(), Some(0), "{resume_out:?}");
    let resumed: Value = serde_json::from_slice(&resume_out.stdout).unwrap();
    assert_eq!(resumed, handoff);

    fs::write(
        root.join("domain/src/reservation.rs"),
        "pub fn renamed() {}\n",
    )
    .unwrap();
    let resumed_after = run_cli(root, &["semantic", "resume", "--json"]).unwrap();
    assert_eq!(resumed_after.status.code(), Some(0));
    let resumed_after: Value = serde_json::from_slice(&resumed_after.stdout).unwrap();
    assert_eq!(resumed_after["exploredLinks"], json!([anchor]));
    assert_eq!(resumed_after["openUnknowns"], json!(["unknown.rust-outcome"]));
}

#[test]
fn m16_control_tools_refuse_stale_or_unindexed_rust_repos_without_sql_fabrication() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let root = root.as_path();
    init_rust_fixture(root);
    let head = String::from_utf8(
        Command::new("git")
            .current_dir(root)
            .args(["rev-parse", "--verify", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let head = head.trim();
    seed_rust_index_db(root, head, &format!("sha256:{}", "e".repeat(64)));
    fs::write(
        root.join("domain/src/reservation.rs"),
        "pub fn confirm_mutated() -> bool { false }\n",
    )
    .unwrap();

    let transition_file = root.join("transition-query.json");
    fs::write(
        &transition_file,
        json!({
            "fromState": "OBSERVED",
            "toState": "MODELED",
            "risk": "R0",
            "subject": "change.rust-impact",
            "planningCommit": format!("git:{head}"),
            "evaluatedAt": "2026-10-17T10:05:00.000Z",
            "proofObligations": ["baseline_captured"],
            "changesL4Invariant": false,
            "attestationRequests": [],
        })
        .to_string(),
    )
    .unwrap();
    let transition_out = run_cli(
        root,
        &[
            "control",
            "authorize-transition",
            "--root",
            root.to_str().unwrap(),
            "--input",
            transition_file.to_str().unwrap(),
            "--json",
        ],
    )
    .unwrap();
    assert_eq!(
        transition_out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&transition_out.stderr)
    );
    let transition: Value = serde_json::from_slice(&transition_out.stdout).unwrap();
    assert_eq!(transition["kind"], "authorize_transition", "{transition}");
    assert_eq!(transition["terminalStatus"], "refused", "{transition}");
    assert_eq!(transition["reasonCodes"], json!(["INDEX_STALE"]), "{transition}");
    assert!(transition["payload"].is_null(), "{transition}");

    let deletion_file = root.join("deletion-query.json");
    fs::write(
        &deletion_file,
        json!({
            "subject": "sym:function:domain/src/reservation.rs:confirm",
            "planningCommit": format!("git:{head}"),
            "evaluatedAt": "2026-10-17T10:05:00.000Z",
            "attestationRequests": [],
        })
        .to_string(),
    )
    .unwrap();
    let deletion_out = run_cli(
        root,
        &[
            "control",
            "authorize-deletion",
            "--root",
            root.to_str().unwrap(),
            "--input",
            deletion_file.to_str().unwrap(),
            "--json",
        ],
    )
    .unwrap();
    assert_eq!(
        deletion_out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&deletion_out.stderr)
    );
    let deletion: Value = serde_json::from_slice(&deletion_out.stdout).unwrap();
    assert_eq!(deletion["kind"], "authorize_deletion", "{deletion}");
    assert_eq!(deletion["terminalStatus"], "refused", "{deletion}");
    assert_eq!(deletion["reasonCodes"], json!(["INDEX_STALE"]), "{deletion}");
    assert!(deletion["payload"].is_null(), "{deletion}");

    let graph = mcp_read_only(root, "control_graph", &json!({}));
    assert!(
        graph.is_null() || graph["terminalStatus"] == "refused",
        "stale Rust repo must never return a fresh coordinate graph: {graph}"
    );
    if !graph.is_null() {
        assert_eq!(graph["reasonCodes"], json!(["INDEX_STALE"]));
        assert!(graph["payload"].is_null());
    }
}

#[cfg(feature = "mcp-verify-authorization-proof")]
mod rust_capsule_verification {
    use super::*;

    const BASE_REQUEST: &str = include_str!(
        "../../../../packages/change-authorization-verifier/test/fixtures/frozen-request.json"
    );

    fn jcs_domain_hash(domain: &[u8], value: &Value) -> String {
        let encoded = serde_json_canonicalizer::to_string(value).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(domain);
        hasher.update(encoded.as_bytes());
        format!("sha256:{:x}", hasher.finalize())
    }

    fn jcs_obj_domain_hash(domain: &str, value: &Value) -> String {
        let envelope = json!({"domain": domain, "value": value});
        let encoded = serde_json_canonicalizer::to_string(&envelope).unwrap();
        let digest = Sha256::digest(encoded.as_bytes());
        format!("sha256:{digest:x}")
    }

    fn build_rust_coordinate_request() -> Value {
        let mut req: Value = serde_json::from_str(BASE_REQUEST).unwrap();
        let coord = "repo:sym:function:domain/src/reservation.rs:confirm";
        let path = "domain/src/reservation.rs";

        let bundle = &mut req["capsule"]["basis"]["record"]["request"]["planningBundle"];
        bundle["taskEnvelope"]["resolvedBindings"][0]["coordinateId"] = json!(coord);
        bundle["taskEnvelope"]["resolvedBindings"][0]["repositoryPath"] = json!(path);
        bundle["taskEnvelope"]["resolvedBindings"][0]["scope"]["path"] = json!(path);
        bundle["taskEnvelope"]["declaredReconciliationScope"]["path"] = json!(path);

        let mut env_payload = bundle["taskEnvelope"].clone();
        env_payload.as_object_mut().unwrap().remove("envelopeHash");
        let env_hash = jcs_obj_domain_hash("SEMCTX_TASK_ENVELOPE_V1\0", &env_payload);
        bundle["taskEnvelope"]["envelopeHash"] = json!(env_hash);

        let cs = &mut bundle["semanticChangeSet"];
        cs["envelopeHash"] = json!(env_hash);
        cs["declaredReconciliationScope"]["path"] = json!(path);
        cs["repositoryEditExpectations"][0]["path"] = json!(path);
        cs["repositoryEditExpectations"][0]["coordinateIds"] = json!([coord]);
        let mut cs_payload = cs.clone();
        cs_payload.as_object_mut().unwrap().remove("changeSetHash");
        let cs_hash = jcs_obj_domain_hash("SEMCTX_SEMANTIC_CHANGE_SET_V1\0", &cs_payload);
        cs["changeSetHash"] = json!(cs_hash);

        let mut bundle_payload = bundle.clone();
        bundle_payload.as_object_mut().unwrap().remove("bundleHash");
        let bundle_hash = jcs_obj_domain_hash("SEMCTX_PLANNING_BUNDLE_V1\0", &bundle_payload);
        bundle["bundleHash"] = json!(bundle_hash);

        let record = &mut req["capsule"]["basis"]["record"];
        record["request"]["progress"]["currentCoordinateId"] = json!(coord);
        record["capsule"]["planningBundleHash"] = json!(bundle_hash);
        record["capsule"]["envelopeHash"] = json!(env_hash);
        record["capsule"]["changeSetHash"] = json!(cs_hash);
        record["capsule"]["touchedCoordinateIds"] = json!([coord]);
        record["capsule"]["progress"]["currentCoordinateId"] = json!(coord);
        let mut progress = record["capsule"]["progress"].clone();
        progress.as_object_mut().unwrap().remove("progressHash");
        record["capsule"]["progress"]["progressHash"] =
            json!(jcs_domain_hash(b"SEMCTX_CONTROL_HANDOFF_PROGRESS_V2\0", &progress));
        let mut hcap = record["capsule"].clone();
        hcap.as_object_mut().unwrap().remove("capsuleHash");
        record["capsule"]["capsuleHash"] =
            json!(jcs_domain_hash(b"SEMCTX_CONTROL_HANDOFF_CAPSULE_V2\0", &hcap));

        req["capsule"]["subject"]["declaredReconciliationScope"]["path"] = json!(path);
        req["capsule"]["subject"]["touchedCoordinateIds"] = json!([coord]);
        let mut subj = req["capsule"]["subject"].clone();
        subj.as_object_mut().unwrap().remove("subjectHash");
        req["capsule"]["subject"]["subjectHash"] = json!(jcs_domain_hash(
            b"SEMCTX_CHANGE_AUTHORIZATION_SUBJECT_V1\0",
            &subj
        ));

        req["capsule"]["assertions"][0]["scope"]["coordinateIds"] = json!([coord]);
        let mut assertion = req["capsule"]["assertions"][0].clone();
        assertion.as_object_mut().unwrap().remove("assertionHash");
        let assertion_hash =
            jcs_domain_hash(b"SEMCTX_CHANGE_AUTHORIZATION_EVIDENCE_V1\0", &assertion);
        req["capsule"]["assertions"][0]["assertionHash"] = json!(assertion_hash);

        req["capsule"]["evidenceBundles"][0]["assertionHashes"] = json!([assertion_hash]);
        let mut eb = req["capsule"]["evidenceBundles"][0].clone();
        eb.as_object_mut().unwrap().remove("bundleHash");
        let eb_hash = jcs_domain_hash(b"SEMCTX_CHANGE_AUTHORIZATION_EVIDENCE_BUNDLE_V1\0", &eb);
        req["capsule"]["evidenceBundles"][0]["bundleHash"] = json!(eb_hash);

        req["capsule"]["evidenceUniverse"]["assertionHashes"] = json!([assertion_hash]);
        req["capsule"]["evidenceUniverse"]["bundleHashes"] = json!([eb_hash]);
        let mut univ = req["capsule"]["evidenceUniverse"].clone();
        univ.as_object_mut().unwrap().remove("universeHash");
        req["capsule"]["evidenceUniverse"]["universeHash"] = json!(jcs_domain_hash(
            b"SEMCTX_CHANGE_AUTHORIZATION_EVIDENCE_UNIVERSE_V1\0",
            &univ
        ));

        req["capsule"]["policyEvaluations"][0]["contributingAssertionHashes"] =
            json!([assertion_hash]);
        let mut eval = req["capsule"]["policyEvaluations"][0].clone();
        eval.as_object_mut().unwrap().remove("evaluationHash");
        req["capsule"]["policyEvaluations"][0]["evaluationHash"] = json!(jcs_domain_hash(
            b"SEMCTX_CHANGE_AUTHORIZATION_POLICY_EVALUATION_V1\0",
            &eval
        ));

        let mut cap = req["capsule"].clone();
        cap.as_object_mut().unwrap().remove("capsuleHash");
        req["capsule"]["capsuleHash"] = json!(jcs_domain_hash(
            b"SEMCTX_CHANGE_AUTHORIZATION_CAPSULE_V1\0",
            &cap
        ));
        req
    }

    fn verify(req: &Value) -> (i32, Value) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rust-request.json");
        fs::write(&file, serde_json::to_vec(req).unwrap()).unwrap();
        let out = run_cli(
            dir.path(),
            &["control", "verify-authorization", "rust-request.json", "--json"],
        )
        .unwrap();
        let code = out.status.code().unwrap_or(-1);
        let body: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|_| panic!("stdout not json (code={code}): {}", String::from_utf8_lossy(&out.stderr)));
        (code, body)
    }

    #[test]
    fn m18_offline_verifier_covers_valid_tampered_expired_stale_and_unpinned_rust_capsules() {
        let valid = build_rust_coordinate_request();
        let (code, report) = verify(&valid);
        assert_eq!(code, 0, "{report}");
        assert_eq!(report["result"], "PASSED");
        assert_eq!(report["integrity"]["result"], "VALID");
        assert_eq!(report["authority"]["result"], "MATCHED");
        assert_eq!(report["executionAuthority"], "none");
        assert_eq!(report["blockingEnabled"], false);
        assert_eq!(report["enforcementMode"], "shadow");

        let mut tampered = valid.clone();
        tampered["capsule"]["subject"]["touchedCoordinateIds"] =
            json!(["repo:sym:function:domain/src/reservation.rs:tampered"]);
        let (code, report) = verify(&tampered);
        assert_eq!(code, 3, "{report}");
        assert_eq!(report["result"], "FAILED");
        assert_eq!(report["integrity"]["result"], "INVALID");
        assert_eq!(report["executionAuthority"], "none");

        let mut expired = valid.clone();
        expired["verifiedAt"] = json!("2026-10-01T00:00:00.000Z");
        let (code, report) = verify(&expired);
        assert_eq!(code, 3, "{report}");
        assert_ne!(report["result"], "PASSED", "{report}");
        assert_eq!(report["executionAuthority"], "none");

        let mut stale = valid.clone();
        stale["capsule"]["assertions"][0]["sourceCommit"] = json!("stale-commit");
        let (code, report) = verify(&stale);
        assert_eq!(code, 3, "{report}");
        assert_eq!(report["result"], "FAILED");
        assert_eq!(report["executionAuthority"], "none");

        let mut unpinned = valid;
        unpinned["expectedAuthorityDescriptorDigest"] = Value::Null;
        let (code, report) = verify(&unpinned);
        assert_eq!(code, 3, "{report}");
        assert_eq!(report["result"], "REQUIRE_EVIDENCE");
        assert_eq!(report["authority"]["result"], "UNKNOWN");
        assert_eq!(report["executionAuthority"], "none");
    }
}
