use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[test]
fn cli_compatibility_probes_path_without_requiring_a_workspace_or_searching_current_dir() {
    let directory = tempfile::tempdir().unwrap();
    let host = directory.path().join("host");
    let repository = directory.path().join("repository");
    let bin = directory.path().join("bin");
    for path in [&host, &repository, &bin] {
        std::fs::create_dir(path).unwrap();
    }
    let cli = env!("CARGO_BIN_EXE_semctx");
    let semctx_name = format!("semctx{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(cli, host.join(&semctx_name)).unwrap();

    let missing = request(cli, &host, &repository, &bin);
    assert_eq!(missing["reason"], "CLI_NOT_FOUND");
    assert_eq!(missing["found"], false);

    std::fs::copy(cli, bin.join(&semctx_name)).unwrap();
    let compatible = request(cli, &host, &repository, &bin);
    assert_eq!(compatible["reason"], "CLI_VERSION_COMPATIBLE");
    assert_eq!(compatible["compatible"], true);
    assert_eq!(compatible["version"], compatible["requiredVersion"]);
    assert!(compatible.get("path").is_none());
    assert!(!compatible.to_string().contains(host.to_str().unwrap()));
    assert!(!compatible.to_string().contains(bin.to_str().unwrap()));
    assert!(!repository.join(".semctx").exists());
}

fn request(cli: &str, host: &Path, repository: &Path, bin: &Path) -> Value {
    let mut child = Command::new(cli)
        .arg("--semctx-mcp-native-preview")
        .current_dir(host)
        .env_remove("SEMCTX_ROOT")
        .env("PATH", bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for message in [
        json!({
            "jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"parity","version":"1"}}
        }),
        json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params": {"name":"semctx_cli_compatibility","arguments":{"repositoryRoot":repository}}
        }),
    ] {
        writeln!(stdin, "{message}").unwrap();
    }
    let (writer, replies) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let read = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if writer.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let _handshake = replies.recv_timeout(Duration::from_secs(10)).unwrap();
    let reply: Value =
        serde_json::from_str(&replies.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    read.join().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(reply["id"], 1);
    reply["result"]["structuredContent"].clone()
}
