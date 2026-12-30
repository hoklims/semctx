#![cfg(all(unix, feature = "native-only"))]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use semctx_index_write::{IndexSnapshot, write_fresh_index};
use serde_json::{Value, json};

const CONFIG_V1: &str = r#"{
  "include": ["src/**/*.rs"],
  "exclude": ["target", ".semctx", ".git"],
  "docsDirs": ["docs"],
  "migrationsDirs": ["migrations"],
  "testGlobs": ["tests/**/*.rs"],
  "semanticProvider": "none",
  "blockingRules": [
    {
      "id": "invariant-needs-test",
      "description": "A change touching an invariant-constrained symbol must be covered by a test.",
      "when": "invariant_touched_without_test",
      "severity": "block",
      "tier": "strict"
    }
  ],
  "version": 1
}
"#;

struct McpSession {
    child: Child,
    replies: Receiver<Value>,
    reader: JoinHandle<()>,
    next_id: u64,
}

impl McpSession {
    fn start(root: &Path) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_semctx"));
        command
            .arg0("semctx-mcp")
            .current_dir(root)
            .env("NO_COLOR", "1")
            .env_remove("SEMCTX_ROOT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, replies) = mpsc::channel();
        let reader = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let message = serde_json::from_str::<Value>(&line.unwrap()).unwrap();
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        let mut session = Self {
            child,
            replies,
            reader,
            next_id: 1,
        };
        let init = session.request(json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "m12-m15-m17", "version": "1.0.0" }
            }
        }));
        assert_eq!(init["id"], 0, "{init}");
        session.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        session
    }

    fn send(&mut self, message: Value) {
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
    }

    fn request(&mut self, message: Value) -> Value {
        self.send(message);
        self.replies.recv_timeout(Duration::from_secs(15)).unwrap()
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.request(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
    }

    fn finish(mut self) {
        drop(self.child.stdin.take());
        let output = self.child.wait_with_output().unwrap();
        self.reader.join().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
}

fn cli(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .env("NO_COLOR", "1")
        .env_remove("SEMCTX_ROOT")
        .args(args)
        .output()
        .unwrap()
}

fn init_repo(root: &Path) -> PathBuf {
    let canonical = root.canonicalize().unwrap();
    let workspace = canonical.join(".semctx");
    fs::create_dir_all(workspace.join("semantic/changes")).unwrap();
    fs::write(workspace.join("config.json"), CONFIG_V1).unwrap();
    fs::create_dir_all(canonical.join("src")).unwrap();
    fs::create_dir_all(canonical.join("tests")).unwrap();
    fs::write(
        canonical.join("src/engine.rs"),
        "pub struct Engine;\nimpl Engine {\n    pub fn run(&self) {}\n}\npub enum State { Ready }\npub fn process() {}\n",
    )
    .unwrap();
    fs::write(
        canonical.join("tests/engine_test.rs"),
        "#[test]\nfn engine_runs() {}\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&canonical)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "parity@example.test"]);
    git(&["config", "user.name", "Parity"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "fixture"]);
    canonical
}

fn write_index(root: &Path, snapshot: Value) {
    let index: IndexSnapshot = serde_json::from_value(snapshot).unwrap();
    write_fresh_index(&root.join(".semctx/semctx.db"), &index).unwrap();
}

fn rust_adr0038_snapshot() -> Value {
    json!({
        "graph": {
            "nodes": [
                {
                    "id": "pkg:rust-core",
                    "kind": "package",
                    "name": "rust-core",
                    "filePath": "Cargo.toml",
                    "boundedContext": null,
                    "exported": true,
                    "tags": [],
                    "evidence": [{"filePath": "Cargo.toml", "sourceKind": "code", "startLine": 1, "endLine": 1}],
                    "metadata": {}
                },
                {
                    "id": "mod:src/engine.rs",
                    "kind": "module",
                    "name": "engine",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": true,
                    "tags": [],
                    "evidence": [{"filePath": "src/engine.rs", "sourceKind": "code", "startLine": 1, "endLine": 6}],
                    "metadata": {}
                },
                {
                    "id": "sym:function:src/engine.rs:process",
                    "kind": "function",
                    "name": "process",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": true,
                    "tags": [],
                    "evidence": [{"filePath": "src/engine.rs", "sourceKind": "code", "startLine": 6, "endLine": 6}],
                    "metadata": {}
                },
                {
                    "id": "sym:type:src/engine.rs:Engine",
                    "kind": "type",
                    "name": "Engine",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": true,
                    "tags": [],
                    "evidence": [{"filePath": "src/engine.rs", "sourceKind": "code", "startLine": 1, "endLine": 1}],
                    "metadata": {}
                },
                {
                    "id": "sym:enum:src/engine.rs:State",
                    "kind": "enum",
                    "name": "State",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": true,
                    "tags": [],
                    "evidence": [{"filePath": "src/engine.rs", "sourceKind": "code", "startLine": 5, "endLine": 5}],
                    "metadata": {}
                },
                {
                    "id": "sym:symbol:src/engine.rs:Engine.run",
                    "kind": "symbol",
                    "name": "impl Engine::run",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": true,
                    "tags": ["impl"],
                    "evidence": [{"filePath": "src/engine.rs", "sourceKind": "code", "startLine": 2, "endLine": 4}],
                    "metadata": {}
                },
                {
                    "id": "sym:function:src/engine.rs:dup",
                    "kind": "function",
                    "name": "dup",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": false,
                    "tags": [],
                    "evidence": [{"filePath": "src/engine.rs", "sourceKind": "code", "startLine": 10, "endLine": 10}],
                    "metadata": {}
                },
                {
                    "id": "sym:function:src/engine.rs:dup#2",
                    "kind": "function",
                    "name": "dup",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": false,
                    "tags": [],
                    "evidence": [{"filePath": "src/engine.rs", "sourceKind": "code", "startLine": 12, "endLine": 12}],
                    "metadata": {}
                },
                {
                    "id": "sym:type:src/engine.rs:renamed_role",
                    "kind": "type",
                    "name": "renamed_role",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": true,
                    "tags": [],
                    "evidence": [{"filePath": "src/engine.rs", "sourceKind": "code", "startLine": 14, "endLine": 14}],
                    "metadata": {}
                },
                {
                    "id": "test:tests/engine_test.rs",
                    "kind": "test",
                    "name": "engine_runs",
                    "filePath": "tests/engine_test.rs",
                    "boundedContext": "bc:core",
                    "exported": null,
                    "tags": [],
                    "evidence": [{"filePath": "tests/engine_test.rs", "sourceKind": "test", "startLine": 1, "endLine": 2}],
                    "metadata": {}
                },
                {
                    "id": "contract:engine-api",
                    "kind": "contract",
                    "name": "engine-api",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": true,
                    "tags": [],
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "cap:engine-exec",
                    "kind": "capability",
                    "name": "engine-exec",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": null,
                    "tags": [],
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "bc:core",
                    "kind": "bounded_context",
                    "name": "core",
                    "filePath": null,
                    "boundedContext": null,
                    "exported": null,
                    "tags": [],
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "dec:rust-engine",
                    "kind": "decision",
                    "name": "rust-engine",
                    "filePath": "docs/adr-0001.md",
                    "boundedContext": "bc:core",
                    "exported": null,
                    "tags": [],
                    "evidence": [{"filePath": "docs/adr-0001.md", "sourceKind": "document", "startLine": 1, "endLine": 3}],
                    "metadata": {}
                },
                {
                    "id": "risk:engine-drift",
                    "kind": "risk",
                    "name": "engine-drift",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": null,
                    "tags": [],
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "inv:engine-safe",
                    "kind": "invariant",
                    "name": "engine-safe",
                    "filePath": "src/engine.rs",
                    "boundedContext": "bc:core",
                    "exported": null,
                    "tags": [],
                    "evidence": [],
                    "metadata": {}
                }
            ],
            "edges": [
                {
                    "id": "edge:cap",
                    "kind": "implements_capability",
                    "from": "sym:function:src/engine.rs:process",
                    "to": "cap:engine-exec",
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "edge:verifies",
                    "kind": "verifies",
                    "from": "test:tests/engine_test.rs",
                    "to": "sym:function:src/engine.rs:process",
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "edge:documents",
                    "kind": "documents",
                    "from": "dec:rust-engine",
                    "to": "sym:type:src/engine.rs:Engine",
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "edge:decides",
                    "kind": "decides",
                    "from": "dec:rust-engine",
                    "to": "contract:engine-api",
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "edge:changes",
                    "kind": "changes",
                    "from": "sym:symbol:src/engine.rs:Engine.run",
                    "to": "sym:enum:src/engine.rs:State",
                    "evidence": [],
                    "metadata": {}
                },
                {
                    "id": "edge:contradicts",
                    "kind": "contradicts",
                    "from": "risk:engine-drift",
                    "to": "inv:engine-safe",
                    "evidence": [],
                    "metadata": {}
                }
            ]
        },
        "evidence": [
            {
                "id": "ev:code:src/engine.rs:6:6",
                "filePath": "src/engine.rs",
                "startLine": 6,
                "endLine": 6,
                "sourceKind": "code",
                "excerpt": "pub fn process() {}"
            },
            {
                "id": "ev:code:src/engine.rs:2:4",
                "filePath": "src/engine.rs",
                "startLine": 2,
                "endLine": 4,
                "sourceKind": "code",
                "excerpt": "impl Engine"
            },
            {
                "id": "ev:test:tests/engine_test.rs:1:2",
                "filePath": "tests/engine_test.rs",
                "startLine": 1,
                "endLine": 2,
                "sourceKind": "test",
                "excerpt": "fn engine_runs() {}"
            },
            {
                "id": "ev:document:docs/adr-0001.md:1:3",
                "filePath": "docs/adr-0001.md",
                "startLine": 1,
                "endLine": 3,
                "sourceKind": "document",
                "excerpt": "Decision record"
            }
        ],
        "claims": [
            {
                "id": "claim:b-doc",
                "kind": "decision",
                "statement": "Documented decision for process",
                "subjectNodeIds": ["sym:function:src/engine.rs:process"],
                "evidenceIds": ["ev:document:docs/adr-0001.md:1:3"],
                "authority": 0.9,
                "freshness": 0.9,
                "confidence": 0.9,
                "verificationStatus": "documented",
                "validFrom": null,
                "validUntil": null,
                "tags": []
            },
            {
                "id": "claim:a-doc",
                "kind": "invariant",
                "statement": "Higher-order tie break claim",
                "subjectNodeIds": ["sym:function:src/engine.rs:process"],
                "evidenceIds": ["ev:test:tests/engine_test.rs:1:2"],
                "authority": 0.9,
                "freshness": 0.9,
                "confidence": 0.9,
                "verificationStatus": "documented",
                "validFrom": null,
                "validUntil": null,
                "tags": []
            },
            {
                "id": "claim:z-contradicted",
                "kind": "risk",
                "statement": "Contradicted claim on process",
                "subjectNodeIds": ["sym:function:src/engine.rs:process"],
                "evidenceIds": ["ev:code:src/engine.rs:6:6"],
                "authority": 0.4,
                "freshness": 0.5,
                "confidence": 0.3,
                "verificationStatus": "contradicted",
                "validFrom": null,
                "validUntil": null,
                "tags": []
            },
            {
                "id": "claim:d-deprecated",
                "kind": "deprecation",
                "statement": "Deprecated contract claim",
                "subjectNodeIds": ["sym:function:src/engine.rs:process"],
                "evidenceIds": [],
                "authority": 0.2,
                "freshness": 0.2,
                "confidence": 0.2,
                "verificationStatus": "deprecated",
                "validFrom": null,
                "validUntil": null,
                "tags": []
            }
        ],
        "metadata": {}
    })
}

#[test]
fn m12_cli_and_mcp_inspect_match_on_full_adr0038_rust_facts() {
    let dir = tempfile::tempdir().unwrap();
    let root = init_repo(dir.path());
    write_index(&root, rust_adr0038_snapshot());
    let mut mcp = McpSession::start(&root);

    for (kind, query, expected_id) in [
        ("symbol", "process", "sym:function:src/engine.rs:process"),
        ("symbol", "Engine", "sym:type:src/engine.rs:Engine"),
        ("symbol", "State", "sym:enum:src/engine.rs:State"),
        ("symbol", "Engine.run", "sym:symbol:src/engine.rs:Engine.run"),
        ("any", "mod:src/engine.rs", "mod:src/engine.rs"),
        ("test", "engine_runs", "test:tests/engine_test.rs"),
        ("contract", "engine-api", "contract:engine-api"),
        ("capability", "engine-exec", "cap:engine-exec"),
        ("any", "src/engine.rs:process", "sym:function:src/engine.rs:process"),
    ] {
        let cli_out = cli(
            &root,
            &["inspect", kind, query, "--json", "--root", root.to_str().unwrap()],
        );
        assert!(cli_out.status.success(), "{kind} {query}: {cli_out:?}");
        let cli_json: Value = serde_json::from_slice(&cli_out.stdout).unwrap();
        let mcp_reply = mcp.call(
            "semctx_inspect",
            json!({ "repositoryRoot": root, "kind": kind, "query": query }),
        );
        assert_ne!(mcp_reply["result"]["isError"], true, "{mcp_reply}");
        let mcp_json = mcp_reply["result"]["structuredContent"].clone();
        assert_eq!(cli_json, mcp_json, "CLI/MCP mismatch for {kind} {query}");
        let matched = cli_json["matchedNodes"].as_array().unwrap();
        assert!(
            matched.iter().any(|n| n["id"] == expected_id),
            "{kind} {query}: missing {expected_id} in {matched:?}"
        );
    }

    let process_out = cli(
        &root,
        &["inspect", "symbol", "process", "--json", "--root", root.to_str().unwrap()],
    );
    let report: Value = serde_json::from_slice(&process_out.stdout).unwrap();
    let claim_ids: Vec<&str> = report["relatedClaims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        claim_ids,
        vec![
            "claim:a-doc",
            "claim:b-doc",
            "claim:z-contradicted",
            "claim:d-deprecated"
        ]
    );
    let contradiction_ids: Vec<&str> = report["contradictions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        contradiction_ids,
        vec!["claim:z-contradicted", "claim:d-deprecated"]
    );
    let evidence_ids: Vec<&str> = report["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        evidence_ids,
        vec![
            "ev:code:src/engine.rs:6:6",
            "ev:document:docs/adr-0001.md:1:3",
            "ev:test:tests/engine_test.rs:1:2",
        ]
    );
    let relations = report["relations"].as_array().unwrap();
    assert!(relations.iter().any(|r| {
        r["kind"] == "implements_capability"
            && r["fromName"] == "process"
            && r["toName"] == "engine-exec"
    }));
    assert!(relations.iter().any(|r| {
        r["kind"] == "verifies"
            && r["fromName"] == "engine_runs"
            && r["toName"] == "process"
    }));
    assert_eq!(report["filesToRead"], json!(["src/engine.rs"]));

    let unknown_out = cli(
        &root,
        &["inspect", "module", "engine", "--json", "--root", root.to_str().unwrap()],
    );
    assert!(unknown_out.status.success(), "{unknown_out:?}");
    let unknown_stderr = String::from_utf8_lossy(&unknown_out.stderr);
    assert!(
        unknown_stderr.contains("unknown inspect kind \"module\""),
        "{unknown_stderr}"
    );
    let unknown_json: Value = serde_json::from_slice(&unknown_out.stdout).unwrap();
    assert_eq!(unknown_json["kind"], "any");
    assert_eq!(
        unknown_json["filesToRead"],
        json!(["docs/adr-0001.md", "src/engine.rs", "tests/engine_test.rs"])
    );

    mcp.finish();
}

#[test]
fn m15_semantic_inspect_check_and_change_verify_preserve_rust_anchor_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let root = init_repo(dir.path());
    write_index(&root, rust_adr0038_snapshot());
    let model_path = root.join(".semctx/semantic/model.sem");
    let model_source = concat!(
        "invariant invariant.rust-anchors\n",
        "  rule: Engine anchors stay explicit without rewriting\n",
        "  link: sym:function:src/engine.rs:process\n",
        "  link: sym:function:src/engine.rs:deleted_fn\n",
        "  link: sym:function:src/engine.rs:renamed_role\n",
        "  link: sym:function:src/engine.rs:dup#2\n",
        "  link: sym:symbol:src/engine.rs:Engine.run\n",
    );
    let change_path = root.join(".semctx/semantic/changes/change.rust-anchor.sem");
    let change_source = concat!(
        "change change.rust-anchor\n",
        "  statement: Touch engine anchors without fabricating verification\n",
        "  status: active\n",
        "  preserves: invariant.rust-anchors\n",
        "  link: sym:function:src/engine.rs:process\n",
    );
    fs::write(&model_path, model_source).unwrap();
    fs::write(&change_path, change_source).unwrap();

    let mut mcp = McpSession::start(&root);

    let cli_inspect = cli(
        &root,
        &[
            "semantic",
            "inspect",
            "invariant.rust-anchors",
            "--json",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    assert!(cli_inspect.status.success(), "{cli_inspect:?}");
    let cli_json: Value = serde_json::from_slice(&cli_inspect.stdout).unwrap();
    let mcp_inspect = mcp.call(
        "semctx_semantic_inspect",
        json!({ "repositoryRoot": root, "id": "invariant.rust-anchors" }),
    );
    assert_ne!(mcp_inspect["result"]["isError"], true, "{mcp_inspect}");
    let mcp_json = mcp_inspect["result"]["structuredContent"].clone();
    assert_eq!(cli_json, mcp_json);

    let resolutions = cli_json["linkResolutions"].as_array().unwrap();
    let by_ref = |reference: &str| -> &Value {
        resolutions
            .iter()
            .find(|item| item["link"]["ref"] == reference)
            .unwrap_or_else(|| panic!("missing resolution for {reference} in {resolutions:?}"))
    };
    assert_eq!(by_ref("sym:function:src/engine.rs:process")["resolved"], true);
    assert!(by_ref("sym:function:src/engine.rs:process").get("target").is_none());
    assert_eq!(by_ref("sym:symbol:src/engine.rs:Engine.run")["resolved"], true);
    assert_eq!(by_ref("sym:function:src/engine.rs:deleted_fn")["resolved"], false);
    assert_eq!(
        by_ref("sym:function:src/engine.rs:deleted_fn")["reasonCode"],
        "symbol_gone"
    );
    assert_eq!(by_ref("sym:function:src/engine.rs:renamed_role")["resolved"], false);
    assert_eq!(
        by_ref("sym:function:src/engine.rs:renamed_role")["reasonCode"],
        "role_removed"
    );
    assert_eq!(
        by_ref("sym:function:src/engine.rs:renamed_role")["candidates"],
        json!(["sym:type:src/engine.rs:renamed_role"])
    );
    assert_eq!(by_ref("sym:function:src/engine.rs:dup#2")["resolved"], false);
    assert_eq!(by_ref("sym:function:src/engine.rs:dup#2")["reasonCode"], "ambiguous");
    assert_eq!(
        by_ref("sym:function:src/engine.rs:dup#2")["candidates"],
        json!(["sym:function:src/engine.rs:dup", "sym:function:src/engine.rs:dup#2"])
    );

    let cli_check = cli(
        &root,
        &["semantic", "check", "--json", "--root", root.to_str().unwrap()],
    );
    assert!(!cli_check.status.success(), "{cli_check:?}");
    let cli_check_json: Value = serde_json::from_slice(&cli_check.stdout).unwrap();
    let mcp_check = mcp.call("semctx_semantic_check", json!({ "repositoryRoot": root }));
    assert_ne!(mcp_check["result"]["isError"], true, "{mcp_check}");
    assert_eq!(cli_check_json, mcp_check["result"]["structuredContent"]);
    assert_eq!(cli_check_json["ok"], false);
    assert!(
        cli_check_json["reasonCodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|code| code == "STALE_REPOSITORY_LINK")
    );
    assert!(
        cli_check_json["reasonCodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|code| code == "DURABLE_ANCHOR_IS_TRANSIENT")
    );

    let cli_verify = cli(
        &root,
        &[
            "change",
            "verify",
            "change.rust-anchor",
            "--json",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    let mcp_verify = mcp.call(
        "semctx_change_verify",
        json!({ "repositoryRoot": root, "changeId": "change.rust-anchor" }),
    );
    assert!(!cli_verify.status.success(), "{cli_verify:?}");
    assert_eq!(mcp_verify["result"]["isError"], true, "{mcp_verify}");
    let mcp_verify_err: Value = serde_json::from_str(
        mcp_verify["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(mcp_verify_err["code"], "UNSUPPORTED", "{mcp_verify_err}");
    assert!(!cli_verify.stdout.windows(8).any(|w| w == b"VERIFIED"));

    assert_eq!(fs::read_to_string(&model_path).unwrap(), model_source);
    assert_eq!(fs::read_to_string(&change_path).unwrap(), change_source);

    mcp.finish();
}

#[test]
fn m17_semantic_slice_formats_and_non_fabrication_on_rust_anchors() {
    let dir = tempfile::tempdir().unwrap();
    let root = init_repo(dir.path());
    let model_source = concat!(
        "invariant invariant.bounded\n",
        "  rule: Engine processing stays bounded\n",
        "  tag: critical\n",
        "  link: sym:function:src/engine.rs:process\n",
    );
    fs::write(root.join(".semctx/semantic/model.sem"), model_source).unwrap();
    let mut mcp = McpSession::start(&root);

    let cli_json_out = cli(
        &root,
        &[
            "semantic",
            "slice",
            "--symbol",
            "sym:function:src/engine.rs:process",
            "--format",
            "json",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    assert!(cli_json_out.status.success(), "{cli_json_out:?}");
    let cli_json: Value = serde_json::from_slice(&cli_json_out.stdout).unwrap();
    let mcp_reply = mcp.call(
        "semctx_semantic_slice",
        json!({
            "repositoryRoot": root,
            "symbolRef": "sym:function:src/engine.rs:process"
        }),
    );
    assert_ne!(mcp_reply["result"]["isError"], true, "{mcp_reply}");
    let mcp_structured = &mcp_reply["result"]["structuredContent"];
    assert_eq!(cli_json, mcp_structured["slice"]);
    let mcp_capsule = mcp_structured["capsule"].as_str().unwrap();
    assert!(mcp_capsule.contains("invariant.bounded"), "{mcp_capsule}");
    assert!(mcp_capsule.contains('□'), "{mcp_capsule}");
    assert_eq!(cli_json["invariants"].as_array().unwrap().len(), 1);
    assert_eq!(cli_json["evidence"], json!([]));

    let ascii_out = cli(
        &root,
        &[
            "semantic",
            "slice",
            "--symbol",
            "sym:function:src/engine.rs:process",
            "--format",
            "ascii",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    assert!(ascii_out.status.success(), "{ascii_out:?}");
    let ascii = String::from_utf8(ascii_out.stdout).unwrap();
    assert!(ascii.contains("invariant.bounded"), "{ascii}");
    assert!(ascii.contains("Engine processing stays bounded"), "{ascii}");
    assert!(!ascii.contains('□'), "{ascii}");

    let symbols_out = cli(
        &root,
        &[
            "semantic",
            "slice",
            "--symbol",
            "sym:function:src/engine.rs:process",
            "--format",
            "symbols",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    assert!(symbols_out.status.success(), "{symbols_out:?}");
    let symbols = String::from_utf8(symbols_out.stdout).unwrap();
    assert!(symbols.contains('□'), "{symbols}");
    assert!(symbols.contains("invariant.bounded"), "{symbols}");

    let agent_out = cli(
        &root,
        &[
            "semantic",
            "slice",
            "--symbol",
            "sym:function:src/engine.rs:process",
            "--format",
            "agent",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    assert!(agent_out.status.success(), "{agent_out:?}");
    let agent = String::from_utf8(agent_out.stdout).unwrap();
    assert!(agent.contains("invariant.bounded"), "{agent}");

    let missing_out = cli(
        &root,
        &[
            "semantic",
            "slice",
            "--symbol",
            "sym:function:src/missing.rs:absent",
            "--format",
            "json",
            "--root",
            root.to_str().unwrap(),
        ],
    );
    assert!(missing_out.status.success(), "{missing_out:?}");
    let missing_json: Value = serde_json::from_slice(&missing_out.stdout).unwrap();
    assert_eq!(missing_json["intentions"], json!([]));
    assert_eq!(missing_json["invariants"], json!([]));
    assert_eq!(missing_json["decisions"], json!([]));
    assert_eq!(missing_json["evidence"], json!([]));
    assert_eq!(missing_json["openUnknowns"], json!([]));
    assert_eq!(missing_json["linkedRepository"], json!([]));

    mcp.finish();
}
