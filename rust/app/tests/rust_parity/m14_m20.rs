#![cfg(all(feature = "native-only", any(unix, windows)))]

use semctx_canonical::digest_canonical;
use semctx_index_publication::repository_facts_hash;
use semctx_index_write::{IndexSnapshot, save_index_task_frame, write_initial_index};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const CLEAN_WORKING_DIFF: &str =
    "sha256:21dba70935f8f14f59199087ee440e16bec5dc567d8449b2cedf0c59c592abb1";

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .expect("git must run");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn init_git_repo(root: &Path) {
    fs::write(root.join(".gitignore"), ".semctx/\ntarget/\n").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "initial",
        ],
    );
}

fn commit_all(root: &Path, message: &str) -> String {
    git(root, &["add", "-A"]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            message,
        ],
    );
    git(root, &["rev-parse", "HEAD"])
}

fn semctx(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .args(args)
        .output()
        .expect("semctx binary must run")
}

fn semctx_with_path(root: &Path, args: &[&str], path_env: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .env("PATH", path_env)
        .args(args)
        .output()
        .expect("semctx binary must run")
}

fn v2_rust_config(root: &Path, with_navigation: bool, provider: &str) -> Value {
    let mut cfg = json!({
        "version": 2,
        "repositoryRoot": root.to_string_lossy(),
        "selectionMode": "globs-v1",
        "include": ["**/*.rs"],
        "exclude": ["target/**"],
        "docsDirs": [],
        "migrationsDirs": [],
        "testGlobs": ["tests/**"],
        "languages": {
            "typescript": "off",
            "javascript": "off",
            "python": "off",
            "markdown": "off",
            "sql": "off",
            "rust": "on"
        },
        "semanticProvider": provider,
        "blockingRules": []
    });
    if with_navigation {
        cfg["rust"] = json!({
            "mode": "navigation",
            "trusted": true,
            "rustAnalyzerPath": "/usr/local/bin/rust-analyzer",
            "rustAnalyzerSha256": "0000000000000000000000000000000000000000000000000000000000000000",
            "toolchainRoot": "/usr/local/rust",
            "target": "aarch64-apple-darwin",
            "features": [],
            "budgetMs": 30000
        });
    }
    cfg
}

fn write_rust_index(
    root: &Path,
    config: &Value,
    head_oid: &str,
    facts: Value,
    ledger: Value,
    workspace_nodes: Value,
    negative_evidence_eligible: bool,
    working_diff_hash: &str,
) {
    let semctx_dir = root.join(".semctx");
    fs::create_dir_all(&semctx_dir).unwrap();
    fs::write(
        semctx_dir.join("config.json"),
        serde_json::to_string_pretty(config).unwrap(),
    )
    .unwrap();
    let facts_hash = repository_facts_hash(&facts).unwrap();
    let config_hash = digest_canonical(config).unwrap();
    let plane = json!({
        "schemaVersion": 1,
        "capturedAt": "2026-10-17T10:00:00.000Z",
        "repositoryGraphHash": facts_hash,
        "sidecar": {
            "schemaVersion": 1,
            "partial": true,
            "producerConfigurationDigest": config_hash,
            "factSchemaDigest": facts_hash,
            "sourceDigest": facts_hash,
            "capabilityProfiles": [{
                "profileId": "rust-2021-partial",
                "factKind": "source_structure",
                "scope": {"language": "rust", "dialectVersion": "2021"},
                "completenessClaim": "partial",
                "negativeEvidenceEligible": negative_evidence_eligible
            }],
            "discoveryLedger": ledger,
            "producerResults": [],
            "factBatches": []
        },
        "workspace": {
            "schemaVersion": 1,
            "repositoryId": "repo:fixture",
            "nodes": workspace_nodes,
            "edges": [],
            "candidates": [],
            "diagnostics": []
        },
        "unresolvedReferenceIndexHash": digest_canonical(&json!([])).unwrap()
    });
    let plane_hash = digest_canonical(&plane).unwrap();
    let control = json!({
        "schemaVersion": 2,
        "headCommit": head_oid,
        "capturedAt": "2026-10-17T10:00:00.000Z",
        "repositoryGraphHash": facts_hash,
        "analysisInputHash": facts_hash,
        "semanticModelHash": digest_canonical(&json!([])).unwrap(),
        "workingDiffHash": working_diff_hash,
        "planeAIndexSnapshotHash": plane_hash,
        "attestationSetHash": null
    });
    let mut metadata = BTreeMap::new();
    metadata.insert("plane_a_index_snapshot_v1".to_owned(), plane.to_string());
    metadata.insert("control_index_snapshot_v1".to_owned(), control.to_string());
    metadata.insert("indexed_repository_graph_hash".to_owned(), facts_hash);
    let snapshot: IndexSnapshot = serde_json::from_value(json!({
        "graph": facts["graph"],
        "evidence": facts["evidence"],
        "claims": facts["claims"],
        "metadata": metadata,
    }))
    .unwrap();
    let db = semctx_dir.join("semctx.db");
    let _ = fs::remove_file(&db);
    write_initial_index(&db, &snapshot).unwrap();
}

fn ledger_entry(path: &str, outcome: &str, reasons: Value) -> Value {
    json!({
        "candidateIdentity": format!("rust:{path}"),
        "scope": {
            "language": "rust",
            "dialectVersion": "2021",
            "selectedPaths": [path]
        },
        "selectionDecision": "selected",
        "analysisOutcome": outcome,
        "selectionReasons": [],
        "analysisReasons": reasons,
        "selectedProducer": {"identity": "@semantic-context/rust-analyzer", "version": "0.1.0"}
    })
}

fn seed_chain_repo(root: &Path, with_navigation: bool) -> (String, Value, Value) {
    fs::create_dir_all(root.join("domain/src")).unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::create_dir_all(root.join("consumer/src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"domain\", \"app\", \"consumer\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    fs::write(
        root.join("domain/Cargo.toml"),
        "[package]\nname = \"domain\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        root.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        root.join("consumer/Cargo.toml"),
        "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        root.join("domain/src/lib.rs"),
        "/// @contract: confirmed never exceeds capacity\npub fn confirm(n: u32) -> bool {\n    n > 0\n}\npub fn wrap(n: u32) -> bool {\n    confirm(n)\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("app/src/main.rs"),
        "use domain::wrap;\npub fn entry() -> bool {\n    wrap(1)\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("consumer/src/lib.rs"),
        "pub use domain::confirm;\n",
    )
    .unwrap();
    init_git_repo(root);
    let head = git(root, &["rev-parse", "HEAD"]);
    let config = v2_rust_config(root, with_navigation, "none");
    let facts = json!({
        "graph": {
            "nodes": [
                {"id": "mod:domain/src/lib.rs", "kind": "module", "name": "lib", "filePath": "domain/src/lib.rs", "evidence": [{"filePath": "domain/src/lib.rs", "sourceKind": "code", "startLine": 1, "endLine": 7}], "tags": [], "metadata": {"language": "rust"}},
                {"id": "sym:function:domain/src/lib.rs:confirm", "kind": "function", "name": "confirm", "filePath": "domain/src/lib.rs", "exported": true, "evidence": [{"filePath": "domain/src/lib.rs", "sourceKind": "code", "startLine": 2, "endLine": 4}], "tags": [], "metadata": {"language": "rust"}},
                {"id": "sym:function:domain/src/lib.rs:wrap", "kind": "function", "name": "wrap", "filePath": "domain/src/lib.rs", "exported": true, "evidence": [{"filePath": "domain/src/lib.rs", "sourceKind": "code", "startLine": 5, "endLine": 7}], "tags": [], "metadata": {"language": "rust"}},
                {"id": "mod:app/src/main.rs", "kind": "module", "name": "main", "filePath": "app/src/main.rs", "evidence": [{"filePath": "app/src/main.rs", "sourceKind": "code", "startLine": 1, "endLine": 4}], "tags": [], "metadata": {"language": "rust"}},
                {"id": "sym:function:app/src/main.rs:entry", "kind": "function", "name": "entry", "filePath": "app/src/main.rs", "exported": true, "evidence": [{"filePath": "app/src/main.rs", "sourceKind": "code", "startLine": 2, "endLine": 4}], "tags": [], "metadata": {"language": "rust"}},
                {"id": "mod:consumer/src/lib.rs", "kind": "module", "name": "lib", "filePath": "consumer/src/lib.rs", "evidence": [{"filePath": "consumer/src/lib.rs", "sourceKind": "code", "startLine": 1, "endLine": 1}], "tags": [], "metadata": {"language": "rust"}},
                {"id": "contract:confirm-capacity", "kind": "contract", "name": "confirm-capacity", "evidence": [], "tags": ["booking"], "metadata": {"statement": "confirmed never exceeds capacity"}},
                {"id": "cap:reservation-confirmation", "kind": "capability", "name": "reservation-confirmation", "evidence": [], "tags": [], "metadata": {}}
            ],
            "edges": [
                {"id": "edge:decl:confirm", "from": "mod:domain/src/lib.rs", "to": "sym:function:domain/src/lib.rs:confirm", "kind": "declares", "evidence": [], "metadata": {}},
                {"id": "edge:decl:wrap", "from": "mod:domain/src/lib.rs", "to": "sym:function:domain/src/lib.rs:wrap", "kind": "declares", "evidence": [], "metadata": {}},
                {"id": "edge:decl:entry", "from": "mod:app/src/main.rs", "to": "sym:function:app/src/main.rs:entry", "kind": "declares", "evidence": [], "metadata": {}},
                {"id": "edge:call:wrap-confirm", "from": "sym:function:domain/src/lib.rs:wrap", "to": "sym:function:domain/src/lib.rs:confirm", "kind": "calls", "evidence": [{"filePath": "domain/src/lib.rs", "sourceKind": "code", "startLine": 6, "endLine": 6}], "metadata": {}},
                {"id": "edge:call:entry-wrap", "from": "sym:function:app/src/main.rs:entry", "to": "sym:function:domain/src/lib.rs:wrap", "kind": "calls", "evidence": [{"filePath": "app/src/main.rs", "sourceKind": "code", "startLine": 3, "endLine": 3}], "metadata": {}},
                {"id": "edge:imp:app-domain", "from": "mod:app/src/main.rs", "to": "mod:domain/src/lib.rs", "kind": "imports", "evidence": [{"filePath": "app/src/main.rs", "sourceKind": "code", "startLine": 1, "endLine": 1}], "metadata": {}},
                {"id": "edge:imp:consumer-domain", "from": "mod:consumer/src/lib.rs", "to": "mod:domain/src/lib.rs", "kind": "imports", "evidence": [{"filePath": "consumer/src/lib.rs", "sourceKind": "code", "startLine": 1, "endLine": 1}], "metadata": {}},
                {"id": "edge:decl:contract-confirm", "from": "sym:function:domain/src/lib.rs:confirm", "to": "contract:confirm-capacity", "kind": "declares", "evidence": [], "metadata": {}},
                {"id": "edge:cap:confirm", "from": "sym:function:domain/src/lib.rs:confirm", "to": "cap:reservation-confirmation", "kind": "implements_capability", "evidence": [], "metadata": {}}
            ]
        },
        "evidence": [
            {"id": "ev:code:domain/src/lib.rs:2:4", "filePath": "domain/src/lib.rs", "sourceKind": "code", "startLine": 2, "endLine": 4},
            {"id": "ev:code:domain/src/lib.rs:5:7", "filePath": "domain/src/lib.rs", "sourceKind": "code", "startLine": 5, "endLine": 7},
            {"id": "ev:code:app/src/main.rs:2:4", "filePath": "app/src/main.rs", "sourceKind": "code", "startLine": 2, "endLine": 4},
            {"id": "ev:code:consumer/src/lib.rs:1:1", "filePath": "consumer/src/lib.rs", "sourceKind": "code", "startLine": 1, "endLine": 1}
        ],
        "claims": []
    });
    let ledger = json!([
        ledger_entry("domain/src/lib.rs", "analyzed", json!([])),
        ledger_entry("app/src/main.rs", "analyzed", json!([])),
        ledger_entry("consumer/src/lib.rs", "analyzed", json!([]))
    ]);
    let workspace = json!([
        {"kind": "package", "root": "domain", "identity": "domain"},
        {"kind": "package", "root": "app", "identity": "app"},
        {"kind": "package", "root": "consumer", "identity": "consumer"}
    ]);
    write_rust_index(
        root,
        &config,
        &head,
        facts.clone(),
        ledger,
        workspace,
        false,
        CLEAN_WORKING_DIFF,
    );
    (head, config, facts)
}

#[test]
fn m14_impact_diff_contract_break_direct_transitive_via_and_no_verdict() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    seed_chain_repo(root, true);

    let surfaces_path = root.join("surfaces.json");
    fs::write(
        &surfaces_path,
        serde_json::to_string(&json!({
            "schemaVersion": 1,
            "surfaces": [
                {"name": "domain-core", "include": ["domain/**"]},
                {"name": "app-entry", "include": ["app/**"]},
                {"name": "untouched-area", "include": ["docs/**"]}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    fs::write(
        root.join("domain/src/lib.rs"),
        "/// @contract: confirmed never exceeds capacity\npub fn confirm(n: u32) -> bool {\n    n >= 0\n}\npub fn wrap(n: u32) -> bool {\n    confirm(n)\n}\n",
    )
    .unwrap();

    let out1 = semctx(
        root,
        &[
            "impact",
            "diff",
            "--format",
            "json",
            "--surfaces",
            surfaces_path.to_str().unwrap(),
        ],
    );
    let out2 = semctx(
        root,
        &[
            "impact",
            "diff",
            "--format",
            "json",
            "--surfaces",
            surfaces_path.to_str().unwrap(),
        ],
    );
    assert_eq!(out1.status.code(), Some(0), "{}", String::from_utf8_lossy(&out1.stderr));
    assert_eq!(out1.stdout, out2.stdout, "impact diff must be deterministic");

    let report: Value = serde_json::from_slice(&out1.stdout).unwrap();
    assert_eq!(report["schemaVersion"], 1);
    assert_eq!(report["kind"], "change_impact");
    assert!(report.get("verdict").is_none(), "impact diff must carry no proof verdict");
    assert!(report.get("recommendedTests").is_none());
    assert_eq!(report["analysis"]["binding"]["status"], "bound");
    assert_eq!(report["analysis"]["binding"]["rangeSide"], "old");
    assert_eq!(report["explicitlyUnaffected"], json!([]));

    let units = report["changes"]["units"].as_array().unwrap();
    assert!(units.iter().any(|u| u["id"] == "sym:function:domain/src/lib.rs:confirm" && u["behavioral"] == true));

    let direct = report["directlyAffected"].as_array().unwrap();
    let wrap = direct.iter().find(|t| t["id"] == "sym:function:domain/src/lib.rs:wrap").unwrap();
    assert_eq!(wrap["distance"], 1);
    assert_eq!(wrap["via"].as_array().unwrap().len(), 1);
    assert_eq!(wrap["via"][0]["relation"], "called_by");

    let transitive = report["transitivelyAffected"].as_array().unwrap();
    let entry = transitive.iter().find(|t| t["id"] == "sym:function:app/src/main.rs:entry").unwrap();
    assert_eq!(entry["distance"], 2);
    assert_eq!(entry["via"].as_array().unwrap().len(), 2);

    let possible = report["possiblyAffected"].as_array().unwrap();
    let consumer = possible.iter().find(|t| t["id"] == "mod:consumer/src/lib.rs").unwrap();
    assert_eq!(consumer["distance"], 1);
    assert_eq!(consumer["via"].as_array().unwrap().len(), 1);
    assert_eq!(consumer["via"][0]["relation"], "imported_by");
    assert_eq!(consumer["reason"], "IMPORTS_FILE_OF_CHANGED_DECLARATION");

    let claims = report["exposedClaims"].as_array().unwrap();
    assert!(claims.iter().any(|c| c["id"] == "contract:confirm-capacity" && c["exposure"] == "changed"));

    let surfaces = report["surfaces"].as_array().unwrap();
    assert_eq!(surfaces.iter().find(|s| s["name"] == "domain-core").unwrap()["exposure"], "changed");
    assert_eq!(surfaces.iter().find(|s| s["name"] == "app-entry").unwrap()["exposure"], "transitive");
    assert_eq!(surfaces.iter().find(|s| s["name"] == "untouched-area").unwrap()["exposure"], "not_reached");
}

#[test]
fn m14_impact_diff_benign_comment_added_cfg_test_and_deleted_old_side() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (head, config, facts) = seed_chain_repo(root, false);

    fs::write(
        root.join("domain/src/lib.rs"),
        "/// @contract: confirmed never exceeds capacity\npub fn confirm(n: u32) -> bool {\n    // harmless comment\n    n > 0\n}\npub fn wrap(n: u32) -> bool {\n    confirm(n)\n}\n",
    )
    .unwrap();
    let benign = semctx(root, &["impact", "diff", "--format", "json"]);
    assert_eq!(benign.status.code(), Some(0));
    let benign_report: Value = serde_json::from_slice(&benign.stdout).unwrap();
    assert_eq!(benign_report["explicitlyUnaffected"], json!([]));
    assert!(
        benign_report["changes"]["units"]
            .as_array()
            .unwrap_or_else(|| panic!("expected bound units, got: {benign_report}"))
            .iter()
            .all(|u| u["behavioral"] == false)
    );

    fs::write(
        root.join("domain/src/lib.rs"),
        "/// @contract: confirmed never exceeds capacity\npub fn confirm(n: u32) -> bool {\n    n > 0\n}\npub fn wrap(n: u32) -> bool {\n    confirm(n)\n}\npub fn added() {}\n#[cfg(test)]\npub fn test_only() {}\n",
    )
    .unwrap();
    let added = semctx(root, &["impact", "diff", "--format", "json"]);
    assert_eq!(added.status.code(), Some(0));
    let added_report: Value = serde_json::from_slice(&added.stdout).unwrap();
    let units = added_report["changes"]["units"].as_array().unwrap();
    assert!(units.iter().any(|u| u["kind"] == "added_declaration" && u["side"] == "new" && u["names"] == json!(["added"]) && u["exported"] == true));
    assert!(units.iter().any(|u| u["kind"] == "added_declaration" && u["side"] == "new" && u["names"] == json!(["test_only"]) && u["exported"] == false));

    fs::remove_file(root.join("domain/src/lib.rs")).unwrap();
    let deleted = semctx(root, &["impact", "diff", "--format", "json"]);
    assert_eq!(deleted.status.code(), Some(0));
    let deleted_report: Value = serde_json::from_slice(&deleted.stdout).unwrap();
    assert_eq!(deleted_report["analysis"]["binding"]["rangeSide"], "old");
    assert!(deleted_report["changes"]["units"].as_array().unwrap().iter().any(|u| u["side"] == "old"));
    assert!(
        deleted_report["possiblyAffected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == "mod:consumer/src/lib.rs" && t["reason"] == "IMPORTS_MOVED_OR_DELETED_FILE")
    );

    let partial_ledger = json!([
        ledger_entry("domain/src/lib.rs", "analyzed", json!(["RUST_STRUCTURE_ONLY"])),
        ledger_entry("app/src/main.rs", "unsupported", json!(["RUST_CRATE_MEMBERSHIP_UNPROVEN"]))
    ]);
    write_rust_index(
        root,
        &config,
        &head,
        facts,
        partial_ledger,
        json!([]),
        false,
        CLEAN_WORKING_DIFF,
    );
    let partial = semctx(root, &["impact", "diff", "--format", "json"]);
    assert_eq!(partial.status.code(), Some(0));
    let partial_report: Value = serde_json::from_slice(&partial.stdout).unwrap();
    let codes: Vec<&str> = partial_report["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|u| u["code"].as_str())
        .collect();
    assert!(codes.contains(&"RUST_ANALYSIS_PARTIAL"));
    assert!(codes.contains(&"RUST_ANALYSIS_INCOMPLETE"));
    assert_eq!(partial_report["analysis"]["confidence"]["level"], "low");
    assert_eq!(partial_report["blastRadius"]["complete"], false);
    assert_eq!(partial_report["blastRadius"]["scope"], "unknown");
}

#[test]
fn m14_impact_diff_broken_binding_nulls_derived_fields_and_keeps_explicitly_unaffected_empty() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    seed_chain_repo(root, true);

    let surfaces_path = root.join("surfaces.json");
    fs::write(
        &surfaces_path,
        serde_json::to_string(&json!({
            "schemaVersion": 1,
            "surfaces": [{"name": "domain-core", "include": ["domain/**"]}]
        }))
        .unwrap(),
    )
    .unwrap();

    fs::write(
        root.join("domain/src/lib.rs"),
        "pub fn confirm(n: u32) -> bool { n >= 0 }\npub fn wrap(n: u32) -> bool { confirm(n) }\n",
    )
    .unwrap();
    commit_all(root, "advance head without reindex");

    let out = semctx(
        root,
        &[
            "impact",
            "diff",
            "--format",
            "json",
            "--surfaces",
            surfaces_path.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["analysis"]["binding"]["status"], "broken");
    assert!(report["analysis"]["binding"]["rangeSide"].is_null());
    assert!(report["changes"]["units"].is_null());
    assert!(report["directlyAffected"].is_null());
    assert!(report["transitivelyAffected"].is_null());
    assert!(report["possiblyAffected"].is_null());
    assert!(report["exposedClaims"].is_null());
    assert_eq!(report["explicitlyUnaffected"], json!([]));
    assert_eq!(report["analysis"]["confidence"]["level"], "none");
    assert_eq!(report["blastRadius"]["scope"], "unknown");
    assert_eq!(report["blastRadius"]["complete"], false);
    assert_eq!(report["surfaces"][0]["exposure"], "unknown");
    assert_ne!(
        report["analysis"]["binding"]["freshness"]["verdict"],
        json!("FRESH"),
        "broken binding must never fabricate FRESH freshness"
    );

    let cfg_temp = tempfile::tempdir().unwrap();
    let cfg_root = cfg_temp.path();
    let (_, mut drifted_cfg, _) = seed_chain_repo(cfg_root, false);
    drifted_cfg["testGlobs"] = json!(["tests/**", "integration/**"]);
    fs::write(
        cfg_root.join(".semctx/config.json"),
        serde_json::to_string_pretty(&drifted_cfg).unwrap(),
    )
    .unwrap();
    let cfg_out = semctx(cfg_root, &["impact", "diff", "--format", "json"]);
    assert_eq!(cfg_out.status.code(), Some(0), "{}", String::from_utf8_lossy(&cfg_out.stderr));
    let cfg_report: Value = serde_json::from_slice(&cfg_out.stdout).unwrap();
    assert_eq!(cfg_report["analysis"]["binding"]["status"], "broken");
    assert!(
        cfg_report["analysis"]["binding"]["breaks"]
            .as_array()
            .unwrap()
            .contains(&json!("CONFIG_HASH_MISMATCH")),
        "expected CONFIG_HASH_MISMATCH, got: {}",
        cfg_report["analysis"]["binding"]
    );
    assert!(cfg_report["changes"]["units"].is_null());
    assert_eq!(cfg_report["explicitlyUnaffected"], json!([]));
    assert_ne!(
        cfg_report["analysis"]["binding"]["freshness"]["verdict"],
        json!("FRESH")
    );
}

#[test]
fn m20_context_prepare_selects_rust_evidence_and_distinguishes_provider_absence_vs_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (head, config, facts) = seed_chain_repo(root, false);
    let db = root.join(".semctx/semctx.db");
    let frame = json!({
        "id": "task:01234567",
        "rawTask": "Inspect confirm in domain/src/lib.rs",
        "mode": "bugfix",
        "capabilities": ["reservation-confirmation"],
        "hardInvariants": [],
        "softConstraints": [],
        "boundedContexts": [],
        "observedBehavior": [],
        "expectedBehavior": [],
        "acceptanceEvidence": [],
        "nonGoals": [],
        "riskSurfaces": [],
        "hypotheses": [],
        "createdAt": "2026-10-17T10:00:00.000Z"
    });
    let generation = semctx_index_write::capture_index_generation(&db).unwrap();
    save_index_task_frame(&db, &generation, &frame).unwrap();

    let ok_out = semctx(root, &["context", "prepare", "task:01234567", "--json"]);
    assert_eq!(ok_out.status.code(), Some(0), "{}", String::from_utf8_lossy(&ok_out.stderr));
    let pack: Value = serde_json::from_slice(&ok_out.stdout).unwrap();
    assert_eq!(pack["recommendedReads"][0]["path"], "domain/src/lib.rs");
    assert_eq!(pack["authoritativeClaims"], json!([]));
    assert!(
        pack["meta"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().is_some_and(|s| s.contains("negativeEvidenceEligible: false")))
    );

    let mut absent_cfg = config.clone();
    absent_cfg["semanticProvider"] = json!("cocoindex");
    fs::write(
        root.join(".semctx/config.json"),
        serde_json::to_string_pretty(&absent_cfg).unwrap(),
    )
    .unwrap();
    let empty_bin = tempfile::tempdir().unwrap();
    let absent_out = semctx_with_path(
        root,
        &["context", "prepare", "task:01234567", "--json"],
        empty_bin.path().to_str().unwrap(),
    );
    assert_eq!(absent_out.status.code(), Some(1));
    let absent_err = String::from_utf8_lossy(&absent_out.stderr);
    assert!(absent_err.contains("PROVIDER_UNAVAILABLE"), "got: {absent_err}");
    assert!(!absent_err.contains("outside native preview scope"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let fake_bin = tempfile::tempdir().unwrap();
        let ccc = fake_bin.path().join("ccc");
        fs::write(&ccc, "#!/bin/sh\necho boom >&2\nexit 42\n").unwrap();
        let mut perms = fs::metadata(&ccc).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&ccc, perms).unwrap();

        let fail_out = semctx_with_path(
            root,
            &["context", "prepare", "task:01234567", "--json"],
            fake_bin.path().to_str().unwrap(),
        );
        assert_eq!(fail_out.status.code(), Some(1));
        let fail_err = String::from_utf8_lossy(&fail_out.stderr);
        assert!(fail_err.contains("PROVIDER_FAILURE"), "got: {fail_err}");
        assert!(!fail_err.contains("PROVIDER_UNAVAILABLE"));

        fs::write(&ccc, "#!/bin/sh\necho 0.4.0\n").unwrap();
        let unsealed_out = semctx_with_path(
            root,
            &["context", "prepare", "task:01234567", "--json"],
            fake_bin.path().to_str().unwrap(),
        );
        assert_eq!(unsealed_out.status.code(), Some(1));
        let unsealed_err = String::from_utf8_lossy(&unsealed_out.stderr);
        assert!(
            unsealed_err.contains("PROVIDER_FAILURE")
                && unsealed_err.contains("unsealed"),
            "got: {unsealed_err}"
        );
        assert!(!unsealed_out.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&unsealed_out.stdout)
                .contains("PROVIDER_UNSUPPORTED_IN_NATIVE_RUNTIME")
        );
    }

    let ledger = json!([
        ledger_entry("domain/src/lib.rs", "analyzed", json!([])),
        ledger_entry("app/src/main.rs", "analyzed", json!([]))
    ]);
    write_rust_index(
        root,
        &config,
        &head,
        facts,
        ledger,
        json!([]),
        true,
        CLEAN_WORKING_DIFF,
    );
    let generation = semctx_index_write::capture_index_generation(&db).unwrap();
    save_index_task_frame(&db, &generation, &frame).unwrap();
    let bad_cap = semctx(root, &["context", "prepare", "task:01234567", "--json"]);
    assert_eq!(bad_cap.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_cap.stderr).contains("CAPABILITY_MISSING"),
        "got: {}",
        String::from_utf8_lossy(&bad_cap.stderr)
    );
}
