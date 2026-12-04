#![cfg(any(
    all(unix, feature = "native-only", feature = "unix-mcp-change-open-proof"),
    all(windows, feature = "windows-mcp-legacy-handoff-proof")
))]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[cfg(unix)]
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
        server.descriptor("semctx_change_open"),
        oracle.descriptor("semctx_change_open")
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

#[cfg(any(
    feature = "unix-mcp-legacy-handoff-proof",
    feature = "windows-mcp-legacy-handoff-proof"
))]
#[test]
fn legacy_handoff_matches_bun_after_a_cancelled_request() {
    compare_handoff(false);
    compare_handoff(true);
}

#[cfg(any(
    feature = "unix-mcp-legacy-handoff-proof",
    feature = "windows-mcp-legacy-handoff-proof"
))]
fn compare_handoff(modern: bool) {
    let temporary = tempfile::tempdir().unwrap();
    let roots = temporary.path().canonicalize().unwrap();
    #[cfg(windows)]
    let roots = {
        let text = roots.to_str().unwrap();
        std::path::PathBuf::from(text.strip_prefix("\\\\?\\").unwrap_or(text))
    };
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut outcomes = Vec::new();
    for (name, mut command) in [
        ("bun", {
            let mut command = Command::new("bun");
            command.arg(source.join("packages/mcp-server/src/index.ts"));
            command
        }),
        ("native", {
            let mut command = Command::new(env!("CARGO_BIN_EXE_semctx"));
            command.arg("--semctx-mcp-native-preview");
            command
        }),
    ] {
        let root = roots.join(name);
        fs::create_dir(&root).unwrap();
        let init = Command::new("bun")
            .arg(source.join("apps/cli/src/index.ts"))
            .args(["semantic", "init"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(init.status.success(), "{init:?}");
        let working = root.join(".semctx/working");
        let mut server = McpProcess::start(&mut command, &root);
        let meta = if modern {
            let meta = json!({
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{}
            });
            let discovery = server.request(json!({
                "jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":meta}
            }));
            assert_eq!(discovery["id"], 1);
            assert!(discovery["result"].is_object(), "{discovery}");
            Some(meta)
        } else {
            server.initialize();
            None
        };
        let catalogue = |id| {
            mcp_params(
                json!({"jsonrpc":"2.0","id":id,"method":"tools/list"}),
                meta.as_ref(),
            )
        };
        let descriptor = tool_descriptor(server.request(catalogue(4)), 4, "semctx_handoff");
        let call = |id| {
            mcp_params(
                json!({
                    "jsonrpc":"2.0","id":id,"method":"tools/call",
                    "params":{"name":"semctx_handoff","arguments":{
                        "repositoryRoot":root,"note":"Café\nfollow-up"
                    }}
                }),
                meta.as_ref(),
            )
        };
        let cancel = json!({
            "jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":5}
        });
        let input = server.child.stdin.as_mut().unwrap();
        input
            .write_all(format!("{}\n{cancel}\n", call(5)).as_bytes())
            .unwrap();
        input.flush().unwrap();
        assert_eq!(
            tool_descriptor(server.request(catalogue(7)), 7, "semctx_handoff"),
            descriptor
        );
        assert_eq!(fs::read_dir(&working).unwrap().count(), 0);
        let reply = server.request(call(6));
        assert_eq!(reply["id"], 6);
        assert_ne!(reply["result"]["isError"], true, "{reply}");
        server.finish();

        assert_eq!(fs::read_dir(&working).unwrap().count(), 2);
        let capsule = fs::read_to_string(working.join("handoff.json")).unwrap();
        let receipt: Value = serde_json::from_str(&capsule).unwrap();
        let created_at = receipt["createdAt"].as_str().unwrap();
        let markdown = fs::read_to_string(working.join("handoff.md")).unwrap();
        outcomes.push((
            descriptor,
            reply.to_string().replace(created_at, "<createdAt>"),
            capsule.replace(created_at, "<createdAt>"),
            markdown.replace(created_at, "<createdAt>"),
        ));
    }
    assert_eq!(outcomes[0], outcomes[1]);
}

#[cfg(any(
    feature = "unix-mcp-legacy-handoff-proof",
    feature = "windows-mcp-legacy-handoff-proof"
))]
fn mcp_params(mut request: Value, meta: Option<&Value>) -> Value {
    if let Some(meta) = meta {
        request["params"]["_meta"] = meta.clone();
    }
    request
}

fn tool_descriptor(reply: Value, id: u64, name: &str) -> Value {
    assert_eq!(reply["id"], id);
    let mut tools = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|tool| tool["name"] == name);
    let entry = tools.next().expect("MCP tool descriptor");
    assert!(tools.next().is_none());
    entry.clone()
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

    #[cfg(unix)]
    fn descriptor(&mut self, name: &str) -> Value {
        let result = self.request(json!({"jsonrpc":"2.0","id":4,"method":"tools/list"}));
        tool_descriptor(result, 4, name)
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

#[cfg(unix)]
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
