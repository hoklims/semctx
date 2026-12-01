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
    assert!(command("semantic_check", "{}").is_null());

    let workspace = root.path().join(".semctx");
    fs::create_dir_all(workspace.join("semantic")).unwrap();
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
    assert!(command("semantic_check", "{}").is_null());
    assert!(command("control_status", "{}").is_null());
}
