use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn native_preview_keeps_root_pinning_and_public_error_envelopes_without_bun() {
    let directory = tempfile::tempdir().unwrap();
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"parity","version":"1"}}
    });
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
    let executable = env!("CARGO_BIN_EXE_semctx");
    let mut command = if cfg!(feature = "native-only") {
        let package = directory.path().join("relocated package");
        std::fs::create_dir(&package).unwrap();
        let alias = package.join(format!("semctx-mcp{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(executable, &alias).unwrap();
        Command::new(alias)
    } else {
        let mut command = Command::new(executable);
        command.arg("--semctx-mcp-native-preview");
        command
    };
    let mut child = command
        .current_dir(directory.path())
        .env_remove("SEMCTX_ROOT")
        .env("PATH", directory.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for message in [
            initialize,
            tools,
            call(2, "."),
            call(3, directory.path().join("missing").to_str().unwrap()),
            call(4, first.to_str().unwrap()),
            call(5, second.to_str().unwrap()),
            health(6, json!({"section":"candidates","limit":1})),
            health(7, json!({"section":"candidates","cursor":"invalid"})),
            health(8, json!({"limit":1})),
        ] {
            writeln!(stdin, "{message}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let results: Vec<_> = stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["result"].clone())
        .collect();
    assert_eq!(results.len(), 9);
    assert_eq!(results[1]["tools"].as_array().unwrap().len(), 3);
    assert_eq!(results[1]["tools"][0]["name"], "semctx_semantic_check");
    assert_eq!(results[1]["tools"][1]["name"], "semctx_index_health");
    assert_eq!(results[1]["tools"][2]["name"], "semctx_control_status");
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

    let mut child = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .arg("--semctx-mcp-native-preview")
        .env("SEMCTX_ROOT", &root)
        .env("SEMCTX_TIMEOUT_PROBE", &started)
        .env("PATH", &bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 0, "method": "initialize",
                "params": {"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"parity","version":"1"}}
            }),
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "semctx_index_health","arguments": {"repositoryRoot": root, "budgetMs": 1000}}
            }),
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "semctx_control_status","arguments": {"repositoryRoot": root, "budgetMs": 1000}}
            }),
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {"name": "semctx_index_health","arguments": {"repositoryRoot": root, "budgetMs": 1000, "limit": 1}}
            }),
        )
        .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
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
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    let response: Value = serde_json::from_str(stdout.lines().nth(1).unwrap()).unwrap();
    let result = &response["result"];
    assert!(result.get("isError").is_none());
    let report = &result["structuredContent"];
    assert_eq!(report["status"], "timeout");
    assert_eq!(report["reason"], "HEALTH_BUDGET_EXCEEDED");
    assert_eq!(report["budget"]["budgetMs"], 1000);
    assert!(report["budget"]["elapsedMs"].as_u64().unwrap() >= 1000);
    assert!(report.get("binding").is_none());
    assert!(report.get("freshness").is_none());
    assert!(report.get("coverage").is_none());

    let response: Value = serde_json::from_str(stdout.lines().nth(2).unwrap()).unwrap();
    let report = &response["result"]["structuredContent"];
    assert_eq!(report["verdict"], "TIMEOUT");
    assert_eq!(report["reasons"], json!(["STATUS_BUDGET_EXCEEDED"]));
    assert_eq!(report["canRunHighRiskControl"], false);
    assert_eq!(report["budget"]["budgetMs"], 1000);
    assert!(report["budget"]["elapsedMs"].as_u64().unwrap() >= 1000);
    assert!(report["freshnessSeal"].is_null());

    let response: Value = serde_json::from_str(stdout.lines().nth(3).unwrap()).unwrap();
    assert_eq!(response["result"]["isError"], true);
    let response_text = response["result"]["content"][0]["text"].as_str().unwrap();
    let error: Value = serde_json::from_str(response_text).unwrap();
    assert_eq!(error["code"], "INVALID_TASK_INPUT");
}
