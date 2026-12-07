use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::Duration;

struct Preview {
    child: Child,
    replies: Receiver<Value>,
    reader: JoinHandle<()>,
}

impl Preview {
    fn start(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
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
        Self {
            child,
            replies,
            reader,
        }
    }

    fn send(&mut self, message: Value) {
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
    }

    fn recv(&self) -> Value {
        self.replies.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    fn request(&mut self, message: Value) -> Value {
        self.send(message);
        self.recv()
    }

    fn finish(self) {
        let output = self.child.wait_with_output().unwrap();
        self.reader.join().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            self.replies.try_iter().count(),
            0,
            "unexpected trailing reply"
        );
    }
}

fn launch_preview(directory: &Path) -> Command {
    let executable = env!("CARGO_BIN_EXE_semctx");
    if cfg!(feature = "native-only") {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let _ = directory;
            let mut command = Command::new(executable);
            command.arg0("semctx-mcp");
            command
        }
        #[cfg(not(unix))]
        {
            let package = directory.join("relocated package");
            std::fs::create_dir(&package).unwrap();
            let alias = package.join(format!("semctx-mcp{}", std::env::consts::EXE_SUFFIX));
            std::fs::copy(executable, &alias).unwrap();
            Command::new(alias)
        }
    } else {
        let mut command = Command::new(executable);
        command.arg("--semctx-mcp-native-preview");
        command
    }
}

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"parity","version":"1"}}
    })
}

#[test]
fn native_preview_keeps_root_pinning_and_public_error_envelopes_without_bun() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let tools = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    let call = |id, root: &str| {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "semctx_control_status", "arguments": {"repositoryRoot": root}}
        })
    };
    let health = |id, mut arguments: Value| {
        arguments["repositoryRoot"] = json!(first.to_str().unwrap());
        json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "semctx_index_health", "arguments": arguments}
        })
    };
    let inspect_missing_config = json!({
        "jsonrpc": "2.0", "id": 9, "method": "tools/call",
        "params": {"name": "semctx_inspect", "arguments": {"repositoryRoot": first, "query": "oldSymbol", "kind": "symbol"}}
    });
    let verify_missing_config = json!({
        "jsonrpc": "2.0", "id": 10, "method": "tools/call",
        "params": {"name": "semctx_verify_change", "arguments": {"repositoryRoot": first}}
    });
    let lifecycle = json!({
        "schemaVersion": 1,
        "checkpoint": "after_repository_edits",
        "profile": "implementation",
        "requiredAltitude": 3,
        "recordedStageIds": ["status", "inspect_repository", "status"],
        "priorTouchedCoordinateIds": ["repo:z", "repo:😀", "repo:�"],
        "newlyObservedTouchedCoordinateIds": ["semantic:other", "repo:z"]
    });
    let lifecycle_request = |id, root: &Path, request| {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "semctx_control_agent_lifecycle", "arguments": {"repositoryRoot": root, "request": request}}
        })
    };
    let mut forged = lifecycle.clone();
    forged["executionAuthority"] = json!("none");
    let authority = |id, root: &Path, altitude| {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "semctx_control_authority", "arguments": {
                "repositoryRoot": root, "requiredAltitude": altitude,
                "freshness": {"verdict":"FRESH","canRunHighRiskControl":true}
            }}
        })
    };
    let setup = |id, request| {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "semctx_setup", "arguments":request}
        })
    };
    let mut preview = Preview::start(
        launch_preview(directory.path())
            .current_dir(directory.path())
            .env_remove("SEMCTX_ROOT")
            .env("PATH", directory.path()),
    );
    let results: Vec<_> = [
        initialize(),
        tools,
        call(2, "."),
        call(3, directory.path().join("missing").to_str().unwrap()),
        call(4, first.to_str().unwrap()),
        call(5, second.to_str().unwrap()),
        health(6, json!({"section":"candidates","limit":1})),
        health(7, json!({"section":"candidates","cursor":"invalid"})),
        health(8, json!({"limit":1})),
        inspect_missing_config,
        verify_missing_config,
        lifecycle_request(11, &first, lifecycle),
        lifecycle_request(12, &directory.path().join("missing"), forged),
        authority(13, &first, 0),
        authority(14, &directory.path().join("missing"), 7),
        setup(15, json!({"repositoryRoot":first,"confirm":false})),
        setup(16, json!({"repositoryRoot":first,"confirm":"true"})),
    ]
    .into_iter()
    .map(|message| preview.request(message)["result"].clone())
    .collect();
    preview.finish();
    assert_eq!(results.len(), 17);
    let tool_names: Vec<_> = results[1]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tool_names,
        [
            "semctx_verify_change",
            "semctx_inspect",
            "semctx_prepare_task",
            "semctx_setup",
            "semctx_semantic_check",
            "semctx_semantic_slice",
            "semctx_semantic_inspect",
            "semctx_index_health",
            "semctx_cli_compatibility",
            "semctx_control_status",
            "semctx_control_agent_lifecycle",
            "semctx_control_authority",
            "semctx_change_verify",
            "semctx_resume",
            "semctx_control_explain_why",
            "semctx_control_trace",
            "semctx_control_graph",
            "semctx_control_traversal",
            "semctx_control_refinement_coverage",
            "semctx_control_compare_architecture",
            "semctx_control_impact",
            "semctx_control_explorer",
            "semctx_control_plan",
            "semctx_control_bind_scope",
            "semctx_control_frame_task",
            "semctx_control_plan_change",
        ]
    );
    let error = |index: usize, code: &'static str| {
        let response = &results[index];
        assert_eq!(response["isError"], true);
        assert!(response.get("structuredContent").is_none());
        let message = response["content"][0]["text"].as_str().unwrap();
        let error: Value = serde_json::from_str(message).unwrap();
        assert_eq!(error["code"], code);
        assert!(!message.contains(directory.path().to_str().unwrap()));
    };
    error(2, "INVALID_ARGUMENTS");
    error(3, "REPOSITORY_ROOT_UNAVAILABLE");
    error(5, "REPOSITORY_ROOT_MISMATCH");
    error(7, "INDEX_HEALTH_CURSOR_INVALID");
    error(8, "INVALID_TASK_INPUT");
    error(9, "CONFIG_NOT_FOUND");
    error(10, "CONFIG_NOT_FOUND");
    error(12, "INVALID_ARGUMENTS");
    error(14, "INVALID_ARGUMENTS");
    let authority = &results[13]["structuredContent"];
    assert_eq!(authority["regime"], "autonomous");
    assert_eq!(authority["executionAuthority"], "none");
    assert_eq!(authority["allowsAutonomousWrite"], false);
    assert_eq!(authority["freshness"]["verdict"], "UNSEALED");
    error(16, "INVALID_ARGUMENTS");
    let setup_preflight = &results[15]["structuredContent"];
    assert_eq!(setup_preflight["kind"], "setup_preflight");
    assert_eq!(setup_preflight["requiresUserAuthorization"], true);
    assert_eq!(setup_preflight["next"]["tool"], "semctx_setup");
    assert!(
        setup_preflight["next"]["arguments"]
            .get("confirm")
            .is_none()
    );
    let checkpoint = &results[11]["structuredContent"];
    assert_eq!(checkpoint["stagePresenceVerdict"], "NO_OP");
    assert_eq!(checkpoint["executionAuthority"], "none");
    assert_eq!(checkpoint["sourceContentCollected"], false);
    assert_eq!(checkpoint["blockingEnabled"], false);
    assert_eq!(
        checkpoint["reportHash"],
        "sha256:d63030b86102d46aaf4576e8da8d3c070a59c0a43cc09e3600ebe544abfd026e"
    );
    let report = &results[4]["structuredContent"];
    assert_eq!(report["verdict"], "UNSEALED");
    assert_eq!(report["canRunHighRiskControl"], false);
    assert_eq!(report["reasons"], json!(["REPOSITORY_NOT_INITIALIZED"]));
    let text = results[4]["content"][0]["text"].as_str().unwrap();
    assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), report);
    assert_eq!(results[6]["structuredContent"]["status"], "blocked");
    assert_eq!(results[6]["structuredContent"]["page"]["items"], json!([]));
    let summary = results[6]["content"][0]["text"].as_str().unwrap();
    assert!(summary.starts_with("Index health: blocked;"));
    assert!(!first.join(".semctx").exists());
    assert!(!second.join(".semctx").exists());
}

#[cfg(unix)]
#[test]
fn stops_index_health_preflight_at_budget_without_a_freshness_observation() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repo");
    let bin = directory.path().join("bin");
    let started = directory.path().join("git-started");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(root.join(".semctx")).unwrap();
    fs::write(root.join(".semctx/semctx.db"), "").unwrap();
    fs::create_dir(&bin).unwrap();
    let git = bin.join("git");
    fs::write(
        &git,
        "#!/bin/sh\nprintf '%s\\n' \"$$\" >> \"$SEMCTX_TIMEOUT_PROBE\"\nexec /bin/sleep 5\n",
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();

    let mut preview = Preview::start(
        launch_preview(directory.path())
            .env("SEMCTX_ROOT", &root)
            .env("SEMCTX_TIMEOUT_PROBE", &started)
            .env("PATH", &bin),
    );
    assert_eq!(preview.request(initialize())["id"], 0);
    let response_health = preview.request(json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "semctx_index_health","arguments": {"repositoryRoot": root, "budgetMs": 1000}}
    }));
    let response_status = preview.request(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "semctx_control_status","arguments": {"repositoryRoot": root, "budgetMs": 1000}}
    }));
    let response_invalid = preview.request(json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "semctx_index_health","arguments": {"repositoryRoot": root, "budgetMs": 1000, "limit": 1}}
    }));
    preview.finish();
    let processes = fs::read_to_string(started).unwrap();
    let mut process_ids = processes.lines();
    for _ in 0..2 {
        let pid = process_ids.next().unwrap();
        assert!(pid.parse::<u32>().is_ok());
        let status = Command::new("/bin/ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let process_state = std::str::from_utf8(&status.stdout).unwrap().trim();
        assert!(
            process_state.is_empty() || process_state.starts_with('Z'),
            "Git process {pid} survived deadline in state {process_state}"
        );
    }
    assert!(process_ids.next().is_none());
    let result = &response_health["result"];
    assert!(result.get("isError").is_none());
    let report = &result["structuredContent"];
    assert_eq!(report["status"], "timeout");
    assert_eq!(report["reason"], "HEALTH_BUDGET_EXCEEDED");
    assert_eq!(report["budget"]["budgetMs"], 1000);
    assert!(report["budget"]["elapsedMs"].as_u64().unwrap() >= 1000);
    assert!(report.get("binding").is_none());
    assert!(report.get("freshness").is_none());
    assert!(report.get("coverage").is_none());

    let report = &response_status["result"]["structuredContent"];
    assert_eq!(report["verdict"], "TIMEOUT");
    assert_eq!(report["reasons"], json!(["STATUS_BUDGET_EXCEEDED"]));
    assert_eq!(report["canRunHighRiskControl"], false);
    assert_eq!(report["budget"]["budgetMs"], 1000);
    assert!(report["budget"]["elapsedMs"].as_u64().unwrap() >= 1000);
    assert!(report["freshnessSeal"].is_null());

    assert_eq!(response_invalid["result"]["isError"], true);
    let response_text = response_invalid["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let error: Value = serde_json::from_str(response_text).unwrap();
    assert_eq!(error["code"], "INVALID_TASK_INPUT");
}

#[test]
fn native_preview_worker_refuses_to_observe_without_its_start_acknowledgement() {
    let directory = tempfile::tempdir().unwrap();
    let run = |input: &[u8]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["--semctx-mcp-native-worker", "preview_control_status"])
            .arg(directory.path())
            .arg("{}")
            .env("PATH", directory.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    };
    for input in [b"".as_slice(), b"x"] {
        let output = run(input);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
    }
    let old_bridge = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(["--semctx-mcp-read-only", "preview_control_status"])
        .arg(directory.path())
        .arg("{}")
        .output()
        .unwrap();
    assert!(old_bridge.status.success());
    assert_eq!(
        std::str::from_utf8(&old_bridge.stdout).unwrap().trim(),
        "null"
    );
}

#[cfg(unix)]
#[test]
fn cancelled_verification_kills_its_git_process_and_does_not_change_persisted_evidence() {
    cancel_running_read("semctx_verify_change", "git");
}

#[cfg(unix)]
#[test]
fn cancelled_cli_compatibility_stops_the_running_version_probe() {
    cancel_running_read("semctx_cli_compatibility", "semctx");
}

#[cfg(unix)]
fn cancel_running_read(tool: &str, executable: &str) {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("repository");
    let workspace = root.join(".semctx");
    let bin = directory.path().join("bin");
    let started = directory.path().join("probe-started");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir(&bin).unwrap();
    let database = workspace.join("semctx.db");
    let state = workspace.join("verification-state.json");
    fs::write(&database, b"saved index bytes").unwrap();
    fs::write(&state, b"saved verification evidence").unwrap();
    let external = bin.join(executable);
    fs::write(
        &external,
        "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"$SEMCTX_CANCEL_PROBE\"\nexec /bin/sleep 9\n",
    )
    .unwrap();
    fs::set_permissions(&external, fs::Permissions::from_mode(0o700)).unwrap();

    let mut preview = Preview::start(
        launch_preview(directory.path())
            .env("SEMCTX_ROOT", &root)
            .env("SEMCTX_CANCEL_PROBE", &started)
            .env("PATH", &bin),
    );
    assert_eq!(preview.request(initialize())["id"], 0);
    preview.send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": tool, "arguments": {"repositoryRoot": root}}
    }));
    let deadline = Instant::now() + Duration::from_secs(10);
    let external_pid = loop {
        if let Ok(value) = fs::read_to_string(&started)
            && value.trim().parse::<u32>().is_ok()
        {
            break value.trim().to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "worker never entered {executable}"
        );
        thread::sleep(Duration::from_millis(5));
    };
    let process_field = |pid: &str, field: &str| {
        let process = Command::new("/bin/ps")
            .args(["-o", field, "-p", pid])
            .output()
            .unwrap();
        String::from_utf8(process.stdout).unwrap().trim().to_owned()
    };
    let worker_pid = process_field(&external_pid, "ppid=");
    assert!(worker_pid.parse::<u32>().is_ok());
    preview.send(json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId":1}
    }));
    let after_cancellation = preview.request(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "semctx_verify_change", "arguments": {"repositoryRoot": root, "gitDiff":false}}
    }));
    assert_eq!(
        after_cancellation["id"], 2,
        "cancelled request returned a reply"
    );
    assert_eq!(after_cancellation["result"]["isError"], true);
    assert!(
        process_field(&worker_pid, "stat=").is_empty(),
        "cancelled worker was not reaped"
    );
    let state_of_probe = process_field(&external_pid, "stat=");
    assert!(
        state_of_probe.is_empty() || state_of_probe.starts_with('Z'),
        "cancelled worker left running {executable} process {external_pid} in state {state_of_probe}"
    );
    preview.finish();
    assert_eq!(fs::read(database).unwrap(), b"saved index bytes");
    assert_eq!(fs::read(state).unwrap(), b"saved verification evidence");
    assert!(!workspace.join("semctx.db-wal").exists());
    assert!(!workspace.join("semctx.db-shm").exists());
}

#[test]
fn unavailable_authority_observation_does_not_return_a_regime() {
    let directory = tempfile::tempdir().unwrap();
    let repository = directory.path().join("repository");
    let workspace = repository.join(".semctx");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("config.json"), "{bad").unwrap();
    std::fs::write(workspace.join("semctx.db"), "unusable").unwrap();
    let mut preview = Preview::start(
        launch_preview(directory.path())
            .env("SEMCTX_ROOT", &repository)
            .env("PATH", directory.path()),
    );
    assert_eq!(preview.request(initialize())["id"], 0);
    let response = preview.request(json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name":"semctx_control_authority","arguments":{
            "repositoryRoot":repository,"requiredAltitude":0
        }}
    }));
    preview.finish();
    assert_eq!(response["result"]["isError"], true);
    assert!(response["result"].get("structuredContent").is_none());
    assert!(!response["result"].to_string().contains("autonomous"));
    assert_eq!(
        std::fs::read(workspace.join("config.json")).unwrap(),
        b"{bad"
    );
    assert_eq!(
        std::fs::read(workspace.join("semctx.db")).unwrap(),
        b"unusable"
    );
    assert!(!workspace.join("semctx.db-wal").exists());
    assert!(!workspace.join("semctx.db-shm").exists());
}

#[test]
fn semantic_inspect_resolves_authored_sql_and_markdown_links_and_keeps_index_bytes()
-> std::io::Result<()> {
    use semctx_index_write::{IndexSnapshot, write_fresh_index};
    use std::fs;

    let temporary = tempfile::tempdir()?;
    let root = temporary.path().join("repository");
    let empty_path = temporary.path().join("empty-path");
    let workspace = root.join(".semctx");
    let database = workspace.join("semctx.db");
    let authored = workspace.join("semantic");
    fs::create_dir_all(&authored)?;
    let source = "goal goal.account\n  statement: Keep account identities stable\n  preserves: invariant.account\ninvariant invariant.account\n  rule: Account identities are unique\n  link: file:schema.sql\n  link: file:missing.sql\n  link: file:README.md\n";
    fs::write(authored.join("model.sem"), source)?;
    fs::create_dir(&empty_path)?;
    let mut command = launch_preview(temporary.path());
    command
        .current_dir(&root)
        .env("PATH", &empty_path)
        .env_remove("SEMCTX_ROOT");
    let mut preview = Preview::start(&mut command);
    assert_eq!(preview.request(initialize())["id"], 0);
    preview.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let inspect = |request_id, semantic_id| {
        json!({
            "jsonrpc":"2.0","id":request_id,"method":"tools/call",
            "params":{"name":"semctx_semantic_inspect","arguments":{"repositoryRoot":root,"id":semantic_id}},
        })
    };

    let refusal = preview.request(inspect(1, "invariant.account"));
    assert_eq!(refusal["result"]["isError"], true);
    assert_eq!(
        serde_json::from_str::<Value>(refusal["result"]["content"][0]["text"].as_str().unwrap())?["code"],
        "CONFIG_NOT_FOUND"
    );
    fs::write(workspace.join("config.json"), "{}")?;
    let refusal = preview.request(inspect(2, "invariant.account"));
    assert_eq!(refusal["result"]["isError"], true);
    assert_eq!(
        serde_json::from_str::<Value>(refusal["result"]["content"][0]["text"].as_str().unwrap())?["code"],
        "REPO_NOT_INDEXED"
    );
    assert!(!database.exists());

    let index: IndexSnapshot = serde_json::from_value(json!({
        "graph":{
            "nodes":[{
                "id":"mig:schema.sql","kind":"migration","name":"schema.sql",
                "filePath":"schema.sql","tags":[],"evidence":[],"metadata":{}
            },{
                "id":"doc:README.md","kind":"document","name":"README.md",
                "filePath":"README.md","tags":[],"evidence":[],"metadata":{}
            }],
            "edges":[]
        },
        "claims":[],"evidence":[],"metadata":{}
    }))?;
    write_fresh_index(&database, &index)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    let before = fs::read(&database)?;
    let result = preview.request(inspect(3, "invariant.account"));
    let report = &result["result"]["structuredContent"];
    assert_eq!(report["found"], true);
    assert_eq!(report["node"]["statement"], "Account identities are unique");
    assert_eq!(
        report["incoming"],
        json!([{"from":"goal.account","field":"preserves"}])
    );
    assert_eq!(
        report["linkResolutions"],
        json!([
            {"ownerId":"invariant.account","link":{"kind":"file","ref":"README.md"},"resolved":true},
            {"ownerId":"invariant.account","link":{"kind":"file","ref":"missing.sql"},
             "resolved":false,"reason":"no indexed file matches this path","reasonCode":"path_absent"},
            {"ownerId":"invariant.account","link":{"kind":"file","ref":"schema.sql"},"resolved":true}
        ])
    );
    assert_eq!(
        preview.request(inspect(4, "invariant.absent"))["result"]["structuredContent"],
        json!({"id":"invariant.absent","found":false,"incoming":[],"linkResolutions":[]})
    );
    preview.finish();

    assert_eq!(fs::read(&database)?, before);
    assert_eq!(fs::read_to_string(authored.join("model.sem"))?, source);
    assert!(!workspace.join("semctx.db-wal").exists());
    assert!(!workspace.join("semctx.db-shm").exists());
    Ok(())
}

#[cfg(feature = "mcp-verify-authorization-proof")]
#[test]
fn native_alias_verifies_authorization_in_both_protocol_eras_without_bun() {
    let sealed: Value = serde_json::from_str(include_str!(
        "../../../packages/change-authorization-verifier/test/fixtures/frozen-request.json"
    ))
    .unwrap();
    let expected_text = include_str!(
        "../../../packages/change-authorization-verifier/test/fixtures/frozen-report.jcs.txt"
    )
    .trim_end_matches(['\r', '\n']);
    let expected: Value = serde_json::from_str(expected_text).unwrap();
    for modern in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let working = directory.path().join("offline");
        std::fs::create_dir(&working).unwrap();
        let mut server = Preview::start(
            launch_preview(directory.path())
                .env("PATH", "")
                .env_remove("SEMCTX_ROOT")
                .current_dir(&working),
        );
        let mut params = json!({});
        if modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            });
        } else {
            assert_eq!(
                server.request(initialize())["result"]["protocolVersion"],
                "2025-11-25"
            );
            server.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        }
        let call = |id, request: &Value| {
            let mut params = params.clone();
            params["name"] = json!("semctx_control_verify_authorization");
            params["arguments"] = json!({"request":request});
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":params})
        };
        let report = server.request(call(1, &sealed));
        assert_eq!(report["result"]["content"][0]["text"], expected_text);
        assert_eq!(report["result"]["structuredContent"], expected);
        assert_eq!(
            report["result"]["structuredContent"]["executionAuthority"],
            "none"
        );
        assert_eq!(report["result"].get("_meta").is_some(), modern);

        let mut wrong_pin = sealed.clone();
        wrong_pin["expectedAuthorityDescriptorDigest"] =
            json!(format!("sha256:{}", "0".repeat(64)));
        let refused = server.request(call(2, &wrong_pin));
        let report = &refused["result"]["structuredContent"];
        assert_eq!(report["result"], "FAILED");
        assert_eq!(report["integrity"]["result"], "VALID");
        assert_eq!(report["authority"]["result"], "MISMATCHED");
        assert_eq!(report["executionAuthority"], "none");

        let mut backdated = sealed.clone();
        backdated["verifiedAt"] = json!("2000-01-01T00:00:00Z");
        let refused = server.request(call(3, &backdated));
        assert_eq!(refused["result"]["isError"], true);
        assert_eq!(
            refused["result"]["content"][0]["text"],
            r#"{"code":"INVALID_ARGUMENTS","error":"Tool arguments are invalid"}"#
        );
        assert!(refused["result"].get("structuredContent").is_none());
        let wire = call(4, &sealed).to_string().replacen(
            r#""kind":"change_authorization_capsule""#,
            r#""kind":"change_authorization_capsule\ud800""#,
            1,
        );
        writeln!(server.child.stdin.as_mut().unwrap(), "{wire}").unwrap();
        let refused = server.recv();
        assert_eq!(refused["result"]["structuredContent"]["result"], "FAILED");
        assert_eq!(
            refused["result"]["structuredContent"]["integrity"]["reasons"],
            json!(["CAPSULE_SCHEMA_INVALID"])
        );

        let wire = call(5, &sealed).to_string().replacen(
            r#""kind":"change_authorization_capsule""#,
            r#""kind":"earlier\ud800","kind":"change_authorization_capsule""#,
            1,
        );
        writeln!(server.child.stdin.as_mut().unwrap(), "{wire}").unwrap();
        let recovered = server.recv();
        assert_eq!(recovered["result"]["content"][0]["text"], expected_text);

        let mut offset = sealed.clone();
        offset["verifiedAt"] = json!("2026-08-01T10:00:00+00:00");
        let wire = call(6, &offset).to_string().replacen(
            r#""kind":"change_authorization_capsule""#,
            r#""kind":"change_authorization_capsule\ud800""#,
            1,
        );
        writeln!(server.child.stdin.as_mut().unwrap(), "{wire}").unwrap();
        let refused = server.recv();
        assert_eq!(refused["result"]["isError"], true);
        assert_eq!(
            refused["result"]["content"][0]["text"],
            r#"{"code":"INVALID_ARGUMENTS","error":"Tool arguments are invalid"}"#
        );
        assert!(refused["result"].get("structuredContent").is_none());
        let large_array = format!("[{}0]", "0,".repeat(50_000));
        let poisoned_kind = r#""kind":"change_authorization_capsule\ud800""#;
        let wire = call(7, &sealed).to_string().replacen(
            r#""kind":"change_authorization_capsule""#,
            &format!(r#"{poisoned_kind},"overflow":{large_array}"#),
            1,
        );
        writeln!(server.child.stdin.as_mut().unwrap(), "{wire}").unwrap();
        let refused = server.recv();
        assert_eq!(refused["result"]["isError"], true);
        assert_eq!(
            refused["result"]["content"][0]["text"],
            r#"{"code":"INVALID_ARGUMENTS","error":"Tool arguments are invalid"}"#
        );

        let wire = call(8, &sealed).to_string().replacen(
            r#""kind":"change_authorization_capsule""#,
            &format!(r#""k\u0069nd":{large_array},"kind":"change_authorization_capsule""#),
            1,
        );
        let wire = wire.replacen(
            r#""verifiedAt":"#,
            r#""verifiedAt":"\ud800","verif\u0069edAt":"#,
            1,
        );
        writeln!(server.child.stdin.as_mut().unwrap(), "{wire}").unwrap();
        let recovered = server.recv();
        assert_eq!(recovered["result"]["content"][0]["text"], expected_text);
        server.finish();
        assert_eq!(std::fs::read_dir(&working).unwrap().count(), 0);
    }
}

#[cfg(feature = "mcp-verify-authorization-proof")]
#[test]
fn native_authorization_alias_requires_utc_designator_in_both_protocol_eras() {
    let sealed: Value = serde_json::from_str(include_str!(
        "../../../packages/change-authorization-verifier/test/fixtures/frozen-request.json"
    ))
    .unwrap();
    let cases = [
        ("2026-08-01T10:00:00+00:00", false),
        ("2026-08-01T11:00:00+01:00", false),
        ("2026-08-01T11:00:00+0100", false),
        ("2026-08-01T10:00:00+0000", false),
        ("2026-08-01T10:00:00-0000", false),
        ("2026-08-01T10:00Z", false),
        ("2026-08-01T10:00.123Z", false),
        ("2026-08-01T10:00:00.123456789Z", true),
    ];
    for modern in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let mut server = Preview::start(
            launch_preview(directory.path())
                .env("PATH", "")
                .env_remove("SEMCTX_ROOT"),
        );
        let mut params = json!({"name":"semctx_control_verify_authorization"});
        if modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {}
            });
        } else {
            assert_eq!(
                server.request(initialize())["result"]["protocolVersion"],
                "2025-11-25"
            );
            server.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        }
        for (index, (timestamp, accepted)) in cases.into_iter().enumerate() {
            let mut request = sealed.clone();
            request["verifiedAt"] = json!(timestamp);
            params["arguments"] = json!({"request":request});
            let response = server.request(
                json!({"jsonrpc":"2.0","id":index+1,"method":"tools/call","params":params}),
            );
            assert_eq!(response["result"].get("_meta").is_some(), modern);
            if accepted {
                assert_eq!(response["result"]["structuredContent"]["result"], "PASSED");
                assert_eq!(
                    response["result"]["structuredContent"]["verifiedAt"],
                    timestamp
                );
            } else {
                assert_eq!(response["result"]["isError"], true, "{timestamp}");
                assert_eq!(
                    response["result"]["content"][0]["text"],
                    r#"{"code":"INVALID_ARGUMENTS","error":"Tool arguments are invalid"}"#
                );
                assert!(response["result"].get("structuredContent").is_none());
            }
        }
        for (index, line) in include_str!("fixtures/mcp-authorization-capsule-minutes.jsonl")
            .lines()
            .enumerate()
        {
            let fixture: Value = serde_json::from_str(line).unwrap();
            let mut request = sealed.clone();
            for entry in fixture["replace"].as_array().unwrap() {
                *request.pointer_mut(entry[0].as_str().unwrap()).unwrap() = entry[1].clone();
            }
            params["arguments"] = json!({"request":request});
            let response = server.request(
                json!({"jsonrpc":"2.0","id":index+100,"method":"tools/call","params":params}),
            );
            assert_eq!(
                response["result"]["content"][0]["text"], fixture["oracle"],
                "{}",
                fixture["name"]
            );
            assert_eq!(
                response["result"]["structuredContent"],
                serde_json::from_str::<Value>(fixture["oracle"].as_str().unwrap()).unwrap()
            );
        }
        server.finish();
    }
}
