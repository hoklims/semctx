use serde_json::{Value, json};
use std::fs;
use std::io;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[test]
fn relocated_cli_and_mcp_run_without_a_javascript_runtime() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let package = root.path().join("moved package");
    let caller = root.path().join("caller");
    fs::create_dir(&package)?;
    fs::create_dir(&caller)?;
    let executable = package.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_semctx"), &executable)?;
    let output = Command::new(executable)
        .args(["bench", "--root", "repository with spaces"])
        .current_dir(&caller)
        .env("PATH", &caller)
        .output()?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        b"semctx: command or repository outside native preview scope\n"
    );
    if !cfg!(feature = "native-only") {
        return Ok(());
    }
    let mcp = package.join(format!("semctx-mcp{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_semctx"), &mcp)?;
    let mut child = Command::new(mcp)
        .current_dir(&caller)
        .env("PATH", &caller)
        .env_remove("SEMCTX_ROOT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut input = child.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"relocated","version":"1"}}})
    )?;
    let mut line = String::new();
    stdout.read_line(&mut line)?;
    let initialized: Value = serde_json::from_str(&line)?;
    assert_eq!(initialized["id"], 0);
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"semctx_control_status","arguments":{"repositoryRoot":caller}}})
    )?;
    line.clear();
    stdout.read_line(&mut line)?;
    let report: Value = serde_json::from_str(&line)?;
    assert_eq!(report["id"], 1);
    assert_eq!(report["result"]["structuredContent"]["verdict"], "UNSEALED");
    assert_eq!(
        report["result"]["structuredContent"]["reasons"],
        json!(["REPOSITORY_NOT_INITIALIZED"])
    );
    drop(input);
    let mut trailing = String::new();
    stdout.read_line(&mut trailing)?;
    assert!(trailing.is_empty());
    let output = child.wait_with_output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stderr,
        b"semctx MCP server ready (root: pin-on-first-request)\n"
    );
    Ok(())
}
