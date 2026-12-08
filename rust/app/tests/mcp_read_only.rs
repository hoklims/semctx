use std::fs;
use std::process::Command;

#[test]
fn routes_read_only_tools_without_bun_and_delegates_other_states() {
    let root = tempfile::tempdir().unwrap();
    let command = |tool: &str, request: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["--semctx-mcp-read-only", tool])
            .arg(root.path())
            .arg(request)
            .env("PATH", root.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stderr.is_empty());
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let status = command("control_status", "{}");
    assert_eq!(status["verdict"], "UNSEALED");
    assert_eq!(status["reasons"][0], "REPOSITORY_NOT_INITIALIZED");

    let index = command("index_health", r#"{"section":"candidates","limit":1}"#);
    assert_eq!(index["schemaVersion"], 2);
    assert_eq!(index["page"]["items"], serde_json::json!([]));
    assert!(command("index_health", r#"{"limit":1}"#).is_null());
    let empty = command("semantic_check", "{}");
    assert_eq!(empty["kind"], "semantic_check");
    assert_eq!(empty["ok"], true);
    assert_eq!(empty["counts"]["nodes"], 0);

    let workspace = root.path().join(".semctx");
    fs::create_dir_all(workspace.join("semantic")).unwrap();
    assert_eq!(command("semantic_check", "{}"), empty);
    fs::write(
        workspace.join("semantic/goal.sem"),
        "goal goal.fixture.readable\n  statement: Keep reports readable.\n  status: declared\n",
    )
    .unwrap();
    let semantic = command("semantic_check", "{}");
    assert_eq!(semantic["ok"], true);
    assert_eq!(semantic["counts"]["nodes"], 1);

    assert!(command("unknown", "{}").is_null());
    fs::write(workspace.join("semctx.db"), "").unwrap();
    let semantic = command("semantic_check", "{}");
    if cfg!(all(feature = "native-only", any(unix, windows))) {
        assert_eq!(semantic["readinessError"], "CONFIG_NOT_FOUND");
    } else {
        assert!(semantic.is_null());
    }
    assert!(command("control_status", "{}").is_null());
}

#[test]
fn projects_cli_probe_observations_from_bounded_stdin_without_bun() {
    use std::io::Write;
    use std::process::Stdio;

    let root = tempfile::tempdir().unwrap();
    let run = |input: &[u8]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["--semctx-mcp-read-only", "cli_compatibility"])
            .arg(root.path())
            .arg("--stdin")
            .env("PATH", root.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stderr.is_empty());
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };

    let valid = br#"{"requiredVersion":"0.4.5","observation":{"kind":"execution","stdout":"0.4.5\n","exitCode":0,"timedOut":false}}"#;
    let report = run(valid);
    assert_eq!(
        report,
        serde_json::json!({
            "schemaVersion": 1,
            "kind": "cli_compatibility",
            "found": true,
            "version": "0.4.5",
            "requiredVersion": "0.4.5",
            "compatible": true,
            "reason": "CLI_VERSION_COMPATIBLE",
            "upgradeCommand": "bun install -g semctx@0.4.5"
        })
    );

    assert!(run(br#"{"observation":"#).is_null());
    let mut at_limit = valid.to_vec();
    at_limit.resize(512 * 1024, b' ');
    assert_eq!(run(&at_limit), report);
    at_limit.push(b' ');
    assert!(run(&at_limit).is_null());
}
