#![cfg(all(unix, feature = "native-only", feature = "unix-mcp-change-open-proof"))]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[test]
fn malformed_change_open_does_not_bind_the_first_repository() {
    let temporary = tempfile::tempdir().unwrap();
    let roots = temporary.path().canonicalize().unwrap();
    let first = roots.join("first");
    let second = roots.join("second");
    fs::create_dir(&first).unwrap();
    let workspace = second.join(".semctx");
    fs::create_dir_all(workspace.join("semantic/changes")).unwrap();
    fs::create_dir_all(workspace.join("working")).unwrap();
    fs::write(
        second.join(".gitignore"),
        ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n",
    )
    .unwrap();
    fs::write(
        workspace.join("config.json"),
        include_str!("../../../packages/core/src/config-defaults-v1.json"),
    )
    .unwrap();
    for kind in [
        "assumptions",
        "decisions",
        "evidence",
        "goals",
        "invariants",
        "unknowns",
    ] {
        fs::write(workspace.join(format!("semantic/{kind}.sem")), "").unwrap();
    }
    git(&second, &["init", "-qb", "main"]);
    git(&second, &["config", "core.excludesfile", "/dev/null"]);
    git(
        &second,
        &[
            "add",
            "-f",
            ".gitignore",
            ".semctx/config.json",
            ".semctx/semantic",
        ],
    );
    git(
        &second,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "ordinary scaffold",
        ],
    );

    let mut native = Command::new(env!("CARGO_BIN_EXE_semctx"));
    native.arg("--semctx-mcp-native-preview");
    let mut server = McpProcess::start(&mut native, &roots);
    server.initialize();

    let reference = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/mcp-server/src/index.ts")
        .canonicalize()
        .unwrap();
    let pinned_bun = roots.join("require-bun-1-4-3.ts");
    fs::write(
        &pinned_bun,
        "if (Bun.version !== '1.4.3') throw new Error('Expected Bun 1.4.3');\n",
    )
    .unwrap();
    let mut bun = Command::new("bun");
    bun.arg("--preload").arg(pinned_bun).arg(reference);
    let mut oracle = McpProcess::start(&mut bun, &roots);
    oracle.initialize();
    assert_eq!(
        server.change_open_descriptor(),
        oracle.change_open_descriptor()
    );
    oracle.finish();

    let request = |id, root: &Path, change| {
        json!({
            "jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"semctx_change_open","arguments":{
                "repositoryRoot":root,"id":change,"statement":"Only the second root may be opened"
            }}
        })
    };
    let refused = server.request(request(2, &first, ""));
    assert_eq!(refused["id"], 2);
    assert_eq!(refused["result"]["isError"], true);
    assert!(!first.join(".semctx").exists());

    let opened = server.request(request(3, &second, "account"));
    assert_eq!(opened["id"], 3);
    assert_eq!(opened["result"]["structuredContent"]["provenance"], "agent");
    assert_eq!(
        fs::read(workspace.join("semantic/changes/change.account.sem")).unwrap(),
        fs::read(workspace.join("working/active-change.sem")).unwrap()
    );
    server.finish();
}

const SERVER_TIMEOUT: Duration = Duration::from_secs(10);

struct McpProcess {
    child: Child,
    replies: Receiver<Value>,
    finished: bool,
}

impl McpProcess {
    fn start(command: &mut Command, cwd: &Path) -> Self {
        let mut child = command
            .current_dir(cwd)
            .env_remove("SEMCTX_ROOT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, replies) = mpsc::sync_channel(8);
        thread::spawn(move || {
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
            finished: false,
        }
    }

    fn initialize(&mut self) {
        let result = self.request(json!({
            "jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}
            }
        }));
        assert_eq!(result["id"], 1);
        assert!(result["result"].is_object(), "{result}");
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    }

    fn send(&mut self, message: Value) {
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
    }

    fn request(&mut self, message: Value) -> Value {
        self.send(message);
        self.replies
            .recv_timeout(SERVER_TIMEOUT)
            .expect("bounded MCP reply")
    }

    fn change_open_descriptor(&mut self) -> Value {
        let result = self.request(json!({"jsonrpc":"2.0","id":4,"method":"tools/list"}));
        assert_eq!(result["id"], 4);
        let mut tools = result["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|tool| tool["name"] == "semctx_change_open");
        let entry = tools.next().expect("change open descriptor");
        assert!(tools.next().is_none());
        entry.clone()
    }

    fn bounded_wait(&mut self) -> Option<ExitStatus> {
        let deadline = Instant::now() + SERVER_TIMEOUT;
        loop {
            let status = self.child.try_wait().unwrap();
            if status.is_some() || Instant::now() >= deadline {
                return status;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn finish(mut self) {
        drop(self.child.stdin.take());
        let status = self.bounded_wait().expect("bounded MCP shutdown");
        self.finished = true;
        assert!(status.success(), "{status}");
        assert_eq!(
            self.replies.recv_timeout(SERVER_TIMEOUT),
            Err(RecvTimeoutError::Disconnected),
            "MCP stdout should close with no trailing replies"
        );
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.bounded_wait();
        }
    }
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
}
