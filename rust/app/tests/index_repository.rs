#![cfg(all(feature = "native-only", any(unix, windows)))]

use semctx_index_snapshot::{decode_index_facts, read_checkpointed_index_health_snapshot};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
        .args(["-c", "core.autocrlf=false", "-c", "core.hooksPath="])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn git_indexing_preserves_current_and_stale_verification_bytes() {
    let (_temp, root, binary) = repository();
    git(&root, &["init", "-q", "-b", "main"]);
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
            .contains("stale verification baseline was preserved")
    );
    success(stale);
    assert_eq!(fs::read_to_string(&path).unwrap(), prior);
}

#[test]
fn qualified_rebuild_failure_keeps_the_build_incomplete_until_recovery() {
    let (_temp, root, binary) = repository();
    git(&root, &["init", "-q", "-b", "main"]);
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
    let payload = binary.parent().unwrap();
    let indexer = executable(payload, "semctx-typescript-indexer");
    let real = executable(payload, "semctx-real-indexer");
    fs::rename(&indexer, &real).unwrap();
    let script = payload.join("mutating-indexer.ts");
    fs::write(&script, format!(r#"
const request = await Bun.stdin.json();
const child = Bun.spawn([{}], {{stdin:new Blob([JSON.stringify(request)]),stdout:"pipe",stderr:"pipe"}});
const [stdout, stderr, status] = await Promise.all([new Response(child.stdout).text(),new Response(child.stderr).text(),child.exited]);
if (status === 0 && request.operation !== "capture") {{
    const counter = Bun.file({});
    const count = (await counter.exists() ? Number(await counter.text()) : 0) + 1;
    await Bun.write(counter, String(count));
    if (count === {}) await Bun.write({}, {});
}}
process.stdout.write(stdout);
process.stderr.write(stderr);
process.exitCode = status;
"#, json!(real), json!(payload.join("extraction-count")), after, json!(path), json!(contents))).unwrap();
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
    git(&root, &["init", "-q", "-b", "main"]);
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
    git(&root, &["init", "-q", "-b", "main"]);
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
