//! Integration cases for the private Rust distribution. The general
//! index_repository fixture builds a Bun indexer for the shipping CLI.
use super::super::{executable, health, mcp_call, mcp_status, status, success};
use super::{git, index, initialize_git, verify_json};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

fn digest(path: &Path) -> Vec<u8> {
    let mut sha = Sha256::new();
    std::io::copy(&mut fs::File::open(path).unwrap(), &mut sha).unwrap();
    sha.finalize().to_vec()
}

fn repository() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let bundle = PathBuf::from(
        std::env::var_os("SEMCTX_PREVIEW_TEST_BUNDLE")
            .expect("supply the bin directory from the private CLI/MCP rehearsal"),
    );
    let binary = executable(&bundle, "semctx");
    assert_eq!(
        digest(&binary),
        digest(Path::new(env!("CARGO_BIN_EXE_semctx")))
    );
    assert_eq!(digest(&binary), digest(&executable(&bundle, "semctx-mcp")));
    assert!(!executable(&bundle, "semctx-typescript-indexer").exists());
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir_all(root.join(".semctx")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    initialize_git(&root);
    fs::write(root.join(".git/info/exclude"), ".semctx/\n").unwrap();
    let mut config: Value = serde_json::from_str(include_str!(
        "../../../../../packages/core/src/config-defaults-v1.json"
    ))
    .unwrap();
    config["version"] = json!(2);
    config["selectionMode"] = json!("globs-v1");
    config["include"] = json!(["**/*.{ts,rs,py}"]);
    config["exclude"] = json!(["discard/**"]);
    config["languages"] = json!({"typescript":"on","rust":"on","python":"on"});
    fs::write(root.join(".semctx/config.json"), config.to_string()).unwrap();
    (dir, root, binary)
}

fn commit(root: &Path) {
    git(root, &["add", "--", "."]);
    git(root, &["commit", "-qm", "test change"]);
}

#[test]
fn rust_risk_marker_keeps_partial_analysis_usable() {
    let (_temp, root, binary) = repository();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"sample\"\nversion=\"1.0.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    for amount in [1, 2] {
        fs::write(
            root.join("src/lib.rs"),
            format!(
                "/// @risk duplicate: bill only once\npub fn transfer() -> u32 {{ {amount} }}\n"
            ),
        )
        .unwrap();
        commit(&root);
    }
    assert_eq!(success(index(&binary, &root))["indexed"], true);
    let db = root.join(".semctx/semctx.db");
    let before = digest(&db);
    let current = health(&binary, &root, 2);
    assert_eq!(current["coverage"]["status"], "partial");
    assert_eq!(current["binding"]["status"], "valid");
    let mcp = mcp_call(
        &binary,
        &root,
        "semctx_index_health",
        json!({"section":"evaluations","limit":10,"budgetMs":60000}),
    );
    assert_ne!(mcp["isError"], true, "{mcp}");
    for key in ["coverage", "binding", "freshness"] {
        assert_eq!(mcp["structuredContent"][key], current[key], "{key}");
    }
    assert_eq!(
        mcp["structuredContent"]["page"]["items"],
        current["evaluations"]["decisions"]
    );
    let decisions = current["evaluations"]["decisions"].as_array().unwrap();
    for kind in ["risk", "related_to"] {
        let matching: Vec<_> = decisions
            .iter()
            .filter(|d| d["candidateIdentity"] == "rust:src/lib.rs" && d["factKind"] == kind)
            .collect();
        assert_eq!(matching.len(), 1, "{kind}");
        let decision = matching[0];
        assert_eq!(decision["gates"]["capabilityMatch"], "passed");
        assert_eq!(decision["gates"]["taskRelativeAuthority"], "passed");
        assert_eq!(decision["gates"]["negativeCompleteness"], "failed");
        assert_eq!(decision["admissible"], false);
        assert_eq!(decision["primaryReason"], "NEGATIVE_COMPLETENESS_MISSING");
    }
    let report = verify_json(&binary, &root, &["--base", "HEAD^", "--head", "HEAD"], 0);
    assert_eq!(report["verdict"], "WARN");
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["rule"], "analysis_scope_incomplete");
    assert_eq!(findings[0]["severity"], "warn");
    assert_eq!(findings[0]["tier"], "advisory");
    assert_eq!(digest(&db), before);
}

#[test]
fn an_exclusion_cannot_hide_active_typescript_from_the_compiler() {
    let (_temp, root, binary) = repository();
    fs::write(root.join("src/main.ts"), "export const value = 1;\n").unwrap();
    commit(&root);
    assert_eq!(success(index(&binary, &root))["indexed"], true);
    let db = root.join(".semctx/semctx.db");
    let before = digest(&db);
    fs::create_dir(root.join("discard")).unwrap();
    fs::write(root.join("discard/extra.ts"), "export const other = 2;\n").unwrap();
    git(&root, &["add", "--", "discard/extra.ts"]);
    let refused = super::verify_cli(&binary, &root, &["--staged", "--json"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("outside captured compiler scope: discard/extra.ts")
    );
    assert_eq!(digest(&db), before);
}

#[test]
fn excluded_python_requires_a_fresh_discovery_before_verification() {
    let (_temp, root, binary) = repository();
    fs::write(root.join("src/main.ts"), "export const value = 1;\n").unwrap();
    commit(&root);
    assert_eq!(success(index(&binary, &root))["indexed"], true);
    let db = root.join(".semctx/semctx.db");
    let before = digest(&db);
    fs::create_dir(root.join("discard")).unwrap();
    fs::write(root.join("discard/extra.py"), "def other(): return 2\n").unwrap();
    git(&root, &["add", "--", "discard/extra.py"]);
    let stale = verify_json(&binary, &root, &["--staged"], 3);
    assert_eq!(stale["verdict"], "BLOCK");
    assert_eq!(digest(&db), before);
    commit(&root);
    assert_eq!(success(index(&binary, &root))["indexed"], true);
    let updated = digest(&db);
    let current = health(&binary, &root, 2);
    assert_eq!(current["binding"]["status"], "valid");
    assert_eq!(
        current["reasonSummary"],
        json!(["NEGATIVE_COMPLETENESS_MISSING"])
    );
    assert!(
        current["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| {
                entry["path"] == "discard/extra.py"
                    && entry["selectionDecision"] == "excluded"
                    && entry["analysisOutcome"] == "not_applicable"
            })
    );
    let report = verify_json(&binary, &root, &["--base", "HEAD^", "--head", "HEAD"], 0);
    assert_eq!(report["verdict"], "PASS");
    assert_eq!(digest(&db), updated);
}

#[test]
fn cli_and_mcp_observe_source_drift_without_rewriting_the_index() {
    let (_temp, root, binary) = repository();
    let file = root.join("src/main.ts");
    fs::write(&file, "export const value = 1;\n").unwrap();
    commit(&root);
    assert_eq!(success(index(&binary, &root))["indexed"], true);
    let db = root.join(".semctx/semctx.db");
    let before = digest(&db);
    for (number, expected, code) in [(1, "FRESH", 0), (2, "STALE", 3), (1, "FRESH", 0)] {
        fs::write(&file, format!("export const value = {number};\n")).unwrap();
        let cli = status(&binary, &root, false, code);
        assert_eq!(cli["verdict"], expected);
        assert_eq!(mcp_status(&binary, &root)["structuredContent"], cli);
        assert_eq!(digest(&db), before);
    }
}
