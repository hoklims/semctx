use rusqlite::Connection;
use semctx_canonical::digest_canonical;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

fn executable(directory: &Path, name: &str) -> PathBuf {
    directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn sample_rust_repo() -> PathBuf {
    repo_root().join("examples/sample-rust-repo")
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target);
        } else {
            fs::copy(&path, &target).unwrap();
        }
    }
}

fn prepare_bundle() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let payload = temp.path().join("payload");
    fs::create_dir_all(&payload).unwrap();
    let binary = executable(&payload, "semctx");
    fs::copy(env!("CARGO_BIN_EXE_semctx"), &binary).unwrap();

    if let Ok(bundle_dir) = std::env::var("SEMCTX_TEST_NATIVE_BUNDLE") {
        let bundle_path = PathBuf::from(&bundle_dir);
        let companion = executable(&bundle_path, "semctx-typescript-indexer");
        assert!(
            companion.is_file(),
            "SEMCTX_TEST_NATIVE_BUNDLE={bundle_dir} is missing {}",
            companion.display()
        );
        fs::copy(&companion, executable(&payload, "semctx-typescript-indexer")).unwrap();
        for dir in ["typescript-lib", "rust-parser"] {
            let src = bundle_path.join(dir);
            if src.is_dir() {
                copy_dir_recursive(&src, &payload.join(dir));
            }
        }
        return (temp, binary);
    }

    let current_exe = Path::new(env!("CARGO_BIN_EXE_semctx"));
    if let Some(dir) = current_exe.parent() {
        let companion = executable(dir, "semctx-typescript-indexer");
        let rust_parser = dir.join("rust-parser");
        if companion.is_file() && rust_parser.is_dir() {
            fs::copy(&companion, executable(&payload, "semctx-typescript-indexer")).unwrap();
            copy_dir_recursive(&rust_parser, &payload.join("rust-parser"));
            let ts_lib = dir.join("typescript-lib");
            if ts_lib.is_dir() {
                copy_dir_recursive(&ts_lib, &payload.join("typescript-lib"));
            }
            return (temp, binary);
        }
    }

    let root = repo_root();
    let script = root.join("scripts/build-typescript-indexer.ts");
    let built = Command::new("bun")
        .current_dir(&root)
        .arg(&script)
        .arg(&payload)
        .output()
        .unwrap_or_else(|error| {
            panic!(
                "failed to invoke bun to build semctx-typescript-indexer (set SEMCTX_TEST_NATIVE_BUNDLE or install bun dependencies): {error}"
            )
        });
    assert!(
        built.status.success(),
        "scripts/build-typescript-indexer.ts failed (set SEMCTX_TEST_NATIVE_BUNDLE to a built bundle or install JS dependencies):\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    (temp, binary)
}

fn git(root: &Path, args: &[&str]) -> Output {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn git_init_and_commit(root: &Path, message: &str) {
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
            message,
        ],
    );
}

fn git_commit(root: &Path, message: &str) {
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
            message,
        ],
    );
}

fn base_v2_config(include: Value, languages: Value) -> Value {
    let mut config: Value =
        serde_json::from_str(include_str!("../../../../packages/core/src/config-defaults-v1.json"))
            .unwrap();
    config["version"] = json!(2);
    config["selectionMode"] = json!("globs-v1");
    config["include"] = include;
    config["exclude"] = json!([
        "**/node_modules/**",
        "**/dist/**",
        "**/.semctx/**",
        "**/.git/**",
        "**/coverage/**",
        "**/target/**"
    ]);
    config["testGlobs"] = json!(["**/*.test.ts", "**/*.spec.ts", "test/**/*.ts", "**/tests/**/*.rs"]);
    config["languages"] = languages;
    config
}

fn write_config(root: &Path, config: &Value) {
    fs::create_dir_all(root.join(".semctx")).unwrap();
    fs::write(
        root.join(".semctx/config.json"),
        serde_json::to_string_pretty(config).unwrap(),
    )
    .unwrap();
}

fn run_index(binary: &Path, root: &Path) -> Output {
    Command::new(binary)
        .current_dir(root)
        .args(["index", "--json", "--workers", "1", "--root"])
        .arg(root)
        .output()
        .unwrap()
}

fn run_index_ok(binary: &Path, root: &Path) -> Value {
    let output = run_index(binary, root);
    assert!(
        output.status.success(),
        "index failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn run_index_health(binary: &Path, root: &Path, expected_exit: i32) -> Value {
    let output = Command::new(binary)
        .current_dir(root)
        .args(["index-health", "--json", "--root"])
        .arg(root)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(expected_exit),
        "index-health exit mismatch: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn run_verify_diff(binary: &Path, root: &Path, extra_args: &[&str], expected_exit: i32) -> Value {
    let mut command = Command::new(binary);
    command
        .current_dir(root)
        .args(["verify", "diff", "--format", "json", "--root"])
        .arg(root)
        .args(extra_args);
    let output = command.output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(expected_exit),
        "verify diff {:?} exit mismatch: stdout={} stderr={}",
        extra_args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn mcp_index_health_page(binary: &Path, root: &Path, cursor: Option<&str>) -> Value {
    let mut arguments = json!({
        "repositoryRoot": root,
        "budgetMs": 600000,
        "section": "evaluations",
        "limit": 100
    });
    if let Some(cursor) = cursor {
        arguments["cursor"] = json!(cursor);
    }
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
        json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "rust-parity-m09-m21", "version": "1" }
            }
        })
    )
    .unwrap();
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(30)).unwrap()["id"],
        0
    );
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )
    .unwrap();
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "semctx_index_health",
                "arguments": arguments
            }
        })
    )
    .unwrap();
    let reply = receiver.recv_timeout(Duration::from_secs(90));
    drop(stdin);
    if reply.is_err() {
        child.kill().unwrap();
    }
    let output = child.wait_with_output().unwrap();
    reader.join().unwrap();
    assert!(
        output.status.success(),
        "mcp failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reply = reply.unwrap();
    assert_eq!(reply["id"], 1);
    reply["result"]["structuredContent"].clone()
}

fn mcp_index_health_evaluations(binary: &Path, root: &Path) -> (Value, Vec<Value>) {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    let first = loop {
        let page = mcp_index_health_page(binary, root, cursor.as_deref());
        let page_items = page["page"]["items"]
            .as_array()
            .unwrap_or_else(|| panic!("missing page.items in MCP response: {page}"));
        items.extend(page_items.iter().cloned());
        match page["page"]["nextCursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break page,
        }
    };
    (first, items)
}

fn read_meta(conn: &Connection, key: &str) -> String {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get::<_, String>(0)
    })
    .unwrap()
}

fn write_meta(conn: &Connection, key: &str, value: &str) {
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        [key, value],
    )
    .unwrap();
}

fn reseal_plane_a(root: &Path, mutate: impl FnOnce(&mut Value)) {
    let db = root.join(".semctx/semctx.db");
    let mut conn = Connection::open(&db).unwrap();
    let tx = conn.transaction().unwrap();
    let mut plane: Value =
        serde_json::from_str(&read_meta(&tx, "plane_a_index_snapshot_v1")).unwrap();
    let mut control: Value =
        serde_json::from_str(&read_meta(&tx, "control_index_snapshot_v1")).unwrap();
    mutate(&mut plane);
    plane["sidecarDigest"] = json!(digest_canonical(&plane["sidecar"]).unwrap());
    control["planeAIndexSnapshotHash"] = json!(digest_canonical(&plane).unwrap());
    write_meta(
        &tx,
        "plane_a_index_snapshot_v1",
        &serde_json::to_string(&plane).unwrap(),
    );
    write_meta(
        &tx,
        "control_index_snapshot_v1",
        &serde_json::to_string(&control).unwrap(),
    );
    tx.commit().unwrap();
}

fn setup_sample_rust_repo(temp: &tempfile::TempDir, name: &str) -> PathBuf {
    let root = temp.path().join(name);
    copy_dir_recursive(&sample_rust_repo(), &root);
    git_init_and_commit(&root, "sample rust fixture");
    write_config(
        &root,
        &base_v2_config(
            json!(["**/*.rs", "docs/**/*.md"]),
            json!({ "rust": "on", "markdown": "on" }),
        ),
    );
    root
}

fn is_rust_reservation_scope(scope: &Value) -> bool {
    scope["language"] == "rust"
        && scope["selectedPaths"]
            .as_array()
            .is_some_and(|paths| paths.iter().any(|p| p == "domain/src/reservation.rs"))
}

fn assert_capability_missing_refusal(
    report: &Value,
    decisions: &[Value],
    expected_fact_kind: &str,
    label: &str,
) {
    assert_eq!(report["binding"]["status"], "valid", "{label}: {report}");
    assert_eq!(report["freshness"]["verdict"], "FRESH", "{label}: {report}");
    assert_eq!(
        report["coverage"]["status"], "insufficient",
        "{label}: {report}"
    );
    assert!(
        report["reasonSummary"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item == "CAPABILITY_MISSING")),
        "{label}: missing CAPABILITY_MISSING in {}",
        report["reasonSummary"]
    );
    let decision = decisions
        .iter()
        .find(|d| {
            d["factKind"] == expected_fact_kind
                && d["requestedScopeDescriptor"] == "domain/src/reservation.rs"
        })
        .unwrap_or_else(|| panic!("{label}: missing decision for {expected_fact_kind}: {report}"));
    assert_eq!(decision["admissible"], false, "{label}: {decision}");
    assert_eq!(
        decision["gates"]["capabilityMatch"], "failed",
        "{label}: {decision}"
    );
}

#[test]
fn m09_cli_and_mcp_refuse_resealed_rust_snapshot_with_unknown_capability_tuple() {
    let (bundle, binary) = prepare_bundle();
    for (case, expected_fact_kind) in [
        ("unknown-fact-kind", "runtime_execution"),
        ("unknown-dialect-version", "function"),
        ("unknown-producer-identity", "function"),
    ] {
        let root = setup_sample_rust_repo(&bundle, case);
        run_index_ok(&binary, &root);
        let initial = run_index_health(&binary, &root, 2);
        assert_eq!(initial["binding"]["status"], "valid", "{case}");
        assert_eq!(initial["freshness"]["verdict"], "FRESH", "{case}");
        assert_eq!(initial["coverage"]["status"], "partial", "{case}");

        reseal_plane_a(&root, |plane| {
            let sidecar = &mut plane["sidecar"];
            match case {
                "unknown-fact-kind" => {
                    let mut target_profile_id = None;
                    for profile in sidecar["capabilityProfiles"].as_array_mut().unwrap() {
                        if is_rust_reservation_scope(&profile["scope"])
                            && profile["factKind"] == "function"
                        {
                            target_profile_id = profile["profileId"].as_str().map(str::to_owned);
                            profile["factKind"] = json!("runtime_execution");
                            break;
                        }
                    }
                    let profile_id =
                        target_profile_id.expect("Rust function profile for reservation.rs");
                    for batch in sidecar["factBatches"].as_array_mut().unwrap() {
                        if batch["capabilityProfileIds"]
                            .as_array()
                            .is_some_and(|ids| ids.iter().any(|id| id == &profile_id))
                        {
                            for kind in batch["factKinds"].as_array_mut().unwrap() {
                                if kind == "function" {
                                    *kind = json!("runtime_execution");
                                }
                            }
                        }
                    }
                }
                "unknown-dialect-version" => {
                    for key in [
                        "discoveryLedger",
                        "producerResults",
                        "factBatches",
                        "capabilityProfiles",
                    ] {
                        for item in sidecar[key].as_array_mut().unwrap() {
                            if is_rust_reservation_scope(&item["scope"]) {
                                item["scope"]["dialectVersion"] = json!("2099");
                            }
                        }
                    }
                }
                "unknown-producer-identity" => {
                    for entry in sidecar["discoveryLedger"].as_array_mut().unwrap() {
                        if is_rust_reservation_scope(&entry["scope"]) {
                            entry["selectedProducer"]["identity"] = json!("@evil/rust-analyzer");
                        }
                    }
                    for key in ["producerResults", "factBatches", "capabilityProfiles"] {
                        for item in sidecar[key].as_array_mut().unwrap() {
                            if is_rust_reservation_scope(&item["scope"]) {
                                item["producer"]["identity"] = json!("@evil/rust-analyzer");
                            }
                        }
                    }
                }
                _ => unreachable!(),
            }
        });

        let cli = run_index_health(&binary, &root, 3);
        let cli_decisions = cli["evaluations"]["decisions"].as_array().unwrap();
        assert_capability_missing_refusal(
            &cli,
            cli_decisions,
            expected_fact_kind,
            &format!("cli:{case}"),
        );

        let (mcp, mcp_decisions) = mcp_index_health_evaluations(&binary, &root);
        assert_capability_missing_refusal(
            &mcp,
            &mcp_decisions,
            expected_fact_kind,
            &format!("mcp:{case}"),
        );
    }
}

#[test]
fn m09_adr_0010_cli_gates_fail_on_real_rust_binding_freshness_and_negative_completeness() {
    let (bundle, binary) = prepare_bundle();
    let root = setup_sample_rust_repo(&bundle, "gates-cli");
    run_index_ok(&binary, &root);

    let fresh = run_index_health(&binary, &root, 2);
    assert_eq!(fresh["binding"]["status"], "valid");
    assert_eq!(fresh["freshness"]["verdict"], "FRESH");
    let fn_decision = fresh["evaluations"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| {
            d["requestedScopeDescriptor"] == "domain/src/reservation.rs"
                && d["factKind"] == "function"
        })
        .unwrap();
    assert_eq!(fn_decision["gates"]["discoveryAndScope"], "passed");
    assert_eq!(fn_decision["gates"]["bindingAndIntegrity"], "passed");
    assert_eq!(fn_decision["gates"]["currentFreshness"], "passed");
    assert_eq!(fn_decision["gates"]["capabilityMatch"], "passed");
    assert_eq!(fn_decision["gates"]["negativeCompleteness"], "failed");
    assert_eq!(fn_decision["gates"]["taskRelativeAuthority"], "passed");
    assert_eq!(fn_decision["admissible"], false);

    let cargo_path = root.join("domain/Cargo.toml");
    let original_cargo = fs::read_to_string(&cargo_path).unwrap();
    fs::write(&cargo_path, original_cargo.replace("2021", "2024")).unwrap();
    let stale = run_index_health(&binary, &root, 3);
    assert_eq!(stale["binding"]["status"], "valid");
    assert_eq!(stale["freshness"]["verdict"], "STALE");
    let stale_decision = stale["evaluations"]["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| {
            d["requestedScopeDescriptor"] == "domain/src/reservation.rs"
                && d["factKind"] == "function"
        })
        .unwrap();
    assert_eq!(stale_decision["gates"]["currentFreshness"], "failed");
    fs::write(&cargo_path, original_cargo).unwrap();

    let db = root.join(".semctx/semctx.db");
    let conn = Connection::open(&db).unwrap();
    let mut plane: Value =
        serde_json::from_str(&read_meta(&conn, "plane_a_index_snapshot_v1")).unwrap();
    plane["sidecarDigest"] =
        json!("sha256:0000000000000000000000000000000000000000000000000000000000000000");
    write_meta(
        &conn,
        "plane_a_index_snapshot_v1",
        &serde_json::to_string(&plane).unwrap(),
    );
    drop(conn);
    let broken = run_index_health(&binary, &root, 3);
    assert_eq!(broken["binding"]["status"], "invalid");
    assert_eq!(broken["coverage"]["status"], "insufficient");
}

fn assert_qualified_rust_refusal(report: &Value, path: &str, label: &str) {
    assert_eq!(report["verdict"], "BLOCK", "{label}: {report}");
    assert_eq!(
        report["analysisAdmission"]["status"], "rejected",
        "{label}: {report}"
    );
    assert!(
        report["analysisAdmission"]["changeCoverage"]["files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|file| {
                file["path"] == path
                    && file["status"] == "unsupported"
                    && file["reasons"] == json!(["OUTSIDE_BOUNDED_ESM_TYPESCRIPT_PROFILE"])
            })),
        "{label}: missing OUTSIDE_BOUNDED_ESM_TYPESCRIPT_PROFILE for {path} in {}",
        report["analysisAdmission"]["changeCoverage"]["files"]
    );
}

#[test]
fn m21_qualified_rust_only_checkout_refuses_outside_bounded_profile() {
    let (bundle, binary) = prepare_bundle();
    let root = bundle.path().join("qualified-rust-only");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"only-rust\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn value() -> u32 { 1 }\n").unwrap();
    git_init_and_commit(&root, "initial rust crate");
    let mut cfg = base_v2_config(json!(["src/**/*"]), json!({ "rust": "on" }));
    cfg["selectionMode"] = json!("qualified-static-v1");
    cfg["analysisProfile"] = json!("public-monorepo-static-v1");
    write_config(&root, &cfg);

    fs::write(root.join("src/lib.rs"), "pub fn value() -> u32 { 2 }\n").unwrap();
    run_index_ok(&binary, &root);
    let wt = run_verify_diff(&binary, &root, &[], 3);
    assert_qualified_rust_refusal(&wt, "src/lib.rs", "rust-only working-tree");

    git(&root, &["add", "src/lib.rs"]);
    let staged = run_verify_diff(&binary, &root, &["--staged"], 3);
    assert_qualified_rust_refusal(&staged, "src/lib.rs", "rust-only staged");

    git_commit(&root, "update rust value");
    run_index_ok(&binary, &root);
    let range = run_verify_diff(&binary, &root, &["--base", "HEAD^", "--head", "HEAD"], 3);
    assert_qualified_rust_refusal(&range, "src/lib.rs", "rust-only range");
}

#[test]
fn m21_qualified_mixed_ts_rust_checkout_refuses_outside_bounded_profile() {
    let (bundle, binary) = prepare_bundle();
    let root = bundle.path().join("qualified-mixed");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"mixed\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn value() -> u32 { 1 }\n").unwrap();
    fs::write(
        root.join("src/main.ts"),
        "export function main(): number { return 1; }\n",
    )
    .unwrap();
    git_init_and_commit(&root, "initial mixed repo");
    let mut cfg = base_v2_config(
        json!(["src/**/*"]),
        json!({ "rust": "on", "typescript": "on" }),
    );
    cfg["selectionMode"] = json!("qualified-static-v1");
    cfg["analysisProfile"] = json!("public-monorepo-static-v1");
    write_config(&root, &cfg);

    fs::write(root.join("src/lib.rs"), "pub fn value() -> u32 { 2 }\n").unwrap();
    run_index_ok(&binary, &root);
    let wt = run_verify_diff(&binary, &root, &[], 3);
    assert_qualified_rust_refusal(&wt, "src/lib.rs", "mixed working-tree");

    git(&root, &["add", "src/lib.rs"]);
    let staged = run_verify_diff(&binary, &root, &["--staged"], 3);
    assert_qualified_rust_refusal(&staged, "src/lib.rs", "mixed staged");

    git_commit(&root, "update rust in mixed repo");
    run_index_ok(&binary, &root);
    let range = run_verify_diff(&binary, &root, &["--base", "HEAD^", "--head", "HEAD"], 3);
    assert_qualified_rust_refusal(&range, "src/lib.rs", "mixed range");
}

#[test]
fn m10_m11_rust_outcomes_freshness_binding_and_prior_snapshot_preservation() {
    let (bundle, binary) = prepare_bundle();
    let root = setup_sample_rust_repo(&bundle, "outcomes-disabled");
    let disabled_cfg = base_v2_config(
        json!(["**/*.rs", "docs/**/*.md"]),
        json!({ "rust": "off", "markdown": "on" }),
    );
    write_config(&root, &disabled_cfg);
    run_index_ok(&binary, &root);
    let disabled = run_index_health(&binary, &root, 3);
    assert_eq!(disabled["coverage"]["status"], "insufficient");
    assert!(disabled["coverage"]["disabled"].as_u64().unwrap() > 0);
    assert!(
        disabled["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["language"] == "rust")
            .all(|c| c["analysisOutcome"] == "disabled")
    );

    let root = setup_sample_rust_repo(&bundle, "outcomes-mixed");
    fs::write(root.join("orphan.rs"), "pub fn orphan() -> u32 { 1 }\n").unwrap();
    git_commit(&root, "add orphan rust file");
    run_index_ok(&binary, &root);
    let partial_and_unsupported = run_index_health(&binary, &root, 3);
    assert_eq!(partial_and_unsupported["coverage"]["status"], "insufficient");
    assert!(partial_and_unsupported["coverage"]["analyzed"].as_u64().unwrap() > 0);
    assert!(
        partial_and_unsupported["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == "orphan.rs" && c["analysisOutcome"] == "unsupported")
    );
    fs::remove_file(root.join("orphan.rs")).unwrap();
    git_commit(&root, "remove orphan rust file");
    run_index_ok(&binary, &root);

    let healthy = run_index_health(&binary, &root, 2);
    assert_eq!(healthy["binding"]["status"], "valid");
    assert_eq!(healthy["freshness"]["verdict"], "FRESH");
    assert_eq!(healthy["coverage"]["status"], "partial");
    assert!(
        healthy["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["language"] == "rust")
            .all(|c| c["negativeEvidenceEligible"] == false)
    );

    let reservation_path = root.join("domain/src/reservation.rs");
    let original_reservation = fs::read_to_string(&reservation_path).unwrap();
    fs::write(&reservation_path, format!("{original_reservation}\n")).unwrap();
    let stale_edit = run_index_health(&binary, &root, 3);
    assert_eq!(stale_edit["freshness"]["verdict"], "STALE");
    assert!(
        stale_edit["freshness"]["reasons"]
            .as_array()
            .is_some_and(|reasons| {
                reasons.iter().any(|r| r == "ANALYSIS_INPUT_MISMATCH")
                    && reasons.iter().any(|r| r == "WORKING_DIFF_MISMATCH")
            }),
        "expected ANALYSIS_INPUT_MISMATCH and WORKING_DIFF_MISMATCH: {}",
        stale_edit["freshness"]
    );
    run_index_ok(&binary, &root);
    let dirty = run_index_health(&binary, &root, 2);
    assert_eq!(dirty["freshness"]["verdict"], "DIRTY_KNOWN");
    assert_eq!(
        dirty["freshness"]["reasons"],
        json!(["WORKING_TREE_DIRTY"])
    );
    fs::write(&reservation_path, &original_reservation).unwrap();

    fs::write(root.join("domain/src/broken.rs"), "pub fn broken( {\n").unwrap();
    run_index_ok(&binary, &root);
    let failed = run_index_health(&binary, &root, 3);
    assert_eq!(failed["coverage"]["status"], "insufficient");
    assert!(failed["coverage"]["failed"].as_u64().unwrap() >= 1);
    assert!(
        failed["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == "domain/src/broken.rs" && c["analysisOutcome"] == "failed")
    );

    let db = root.join(".semctx/semctx.db");
    let snapshot_before = fs::read(&db).unwrap();
    let config_path = root.join(".semctx/config.json");
    let good_config = fs::read_to_string(&config_path).unwrap();
    fs::write(&config_path, "{invalid json").unwrap();
    let failed_reindex = run_index(&binary, &root);
    assert!(!failed_reindex.status.success());
    assert_eq!(fs::read(&db).unwrap(), snapshot_before);
    fs::write(&config_path, good_config).unwrap();
}

#[test]
fn m13_verify_diff_scenarios_on_sample_rust_repo() {
    let (bundle, binary) = prepare_bundle();

    let benign_root = setup_sample_rust_repo(&bundle, "m13-benign");
    let reservation = benign_root.join("domain/src/reservation.rs");
    let base_src = fs::read_to_string(&reservation).unwrap();
    fs::write(&reservation, format!("{base_src}\n")).unwrap();
    run_index_ok(&binary, &benign_root);
    let benign = run_verify_diff(&binary, &benign_root, &[], 0);
    assert_eq!(benign["verdict"], "WARN", "{benign}");

    let contract_root = setup_sample_rust_repo(&bundle, "m13-contract-break");
    let reservation = contract_root.join("domain/src/reservation.rs");
    let base_src = fs::read_to_string(&reservation).unwrap();
    fs::write(
        &reservation,
        base_src.replace("        Confirmation::Full", "        Confirmation::Accepted"),
    )
    .unwrap();
    run_index_ok(&binary, &contract_root);
    let contract_break = run_verify_diff(&binary, &contract_root, &[], 3);
    assert_eq!(contract_break["verdict"], "BLOCK", "{contract_break}");
    assert!(
        contract_break["findings"]
            .as_array()
            .is_some_and(|findings| findings.iter().any(|f| {
                f["rule"] == "invariant_touched_without_test"
                    && f["tier"] == "strict"
                    && f["severity"] == "block"
            })),
        "expected strict invariant_touched_without_test finding: {contract_break}"
    );
    assert!(
        contract_break["impactedInvariants"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| {
                item["statement"]
                    .as_str()
                    .is_some_and(|s| s.contains("confirmed seats never exceed total capacity"))
            })),
        "expected reservation invariant in {contract_break}"
    );
    assert!(
        contract_break["impactedContracts"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| {
                item["statement"]
                    .as_str()
                    .is_some_and(|s| s.contains("a full venue refuses confirmation"))
            })),
        "expected reservation contract in {contract_break}"
    );

    let invariant_root = setup_sample_rust_repo(&bundle, "m13-invariant");
    let reservation = invariant_root.join("domain/src/reservation.rs");
    let base_src = fs::read_to_string(&reservation).unwrap();
    fs::write(&reservation, base_src.replace("> 0", ">= 0")).unwrap();
    run_index_ok(&binary, &invariant_root);
    let invariant_break = run_verify_diff(&binary, &invariant_root, &[], 3);
    assert_eq!(invariant_break["verdict"], "BLOCK", "{invariant_break}");
    assert!(
        invariant_break["findings"]
            .as_array()
            .is_some_and(|findings| findings.iter().any(|f| {
                f["rule"] == "invariant_touched_without_test"
                    && f["tier"] == "strict"
                    && f["severity"] == "block"
            })),
        "expected strict invariant_touched_without_test finding: {invariant_break}"
    );

    let advisory_root = setup_sample_rust_repo(&bundle, "m13-advisory");
    let mut cfg = base_v2_config(
        json!(["**/*.rs", "docs/**/*.md"]),
        json!({ "rust": "on", "markdown": "on" }),
    );
    let filtered_rules: Vec<Value> = cfg["blockingRules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|rule| rule["when"] == "contract_changed_without_test")
        .cloned()
        .collect();
    cfg["blockingRules"] = json!(filtered_rules);
    write_config(&advisory_root, &cfg);
    let capacity = advisory_root.join("domain/src/capacity.rs");
    let cap_src = fs::read_to_string(&capacity).unwrap();
    fs::write(&capacity, cap_src.replace("pub total: u32", "pub(crate) total: u32")).unwrap();
    run_index_ok(&binary, &advisory_root);
    let advisory = run_verify_diff(&binary, &advisory_root, &[], 0);
    assert_eq!(advisory["verdict"], "WARN", "{advisory}");
    assert!(
        advisory["findings"]
            .as_array()
            .is_some_and(|findings| findings.iter().any(|f| {
                f["rule"] == "contract_changed_without_test"
                    && f["tier"] == "advisory"
                    && f["severity"] == "warn"
            })),
        "expected advisory contract_changed_without_test finding: {advisory}"
    );

    let db = advisory_root.join(".semctx/semctx.db");
    let conn = Connection::open(&db).unwrap();
    let mut plane: Value =
        serde_json::from_str(&read_meta(&conn, "plane_a_index_snapshot_v1")).unwrap();
    plane["sidecarDigest"] =
        json!("sha256:0000000000000000000000000000000000000000000000000000000000000000");
    write_meta(
        &conn,
        "plane_a_index_snapshot_v1",
        &serde_json::to_string(&plane).unwrap(),
    );
    drop(conn);
    let inadmissible = run_verify_diff(&binary, &advisory_root, &[], 3);
    assert_eq!(inadmissible["verdict"], "BLOCK", "{inadmissible}");
}
