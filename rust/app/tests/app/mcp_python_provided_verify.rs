#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const CONFIG: &str = r#"{"version":2,"selectionMode":"globs-v1","languages":{"python":"on"},"include":["**/*.py"],"exclude":[],"docsDirs":[],"migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[]}"#;

struct McpPreview {
    child: Child,
    replies: Receiver<Value>,
    reader: JoinHandle<()>,
}

impl McpPreview {
    fn start(root: &Path, git_path: &Path, git_config: &Path) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_semctx"));
        for (name, _) in std::env::vars_os() {
            let key = name.to_string_lossy().to_ascii_uppercase();
            if key == "GIT" || key.starts_with("GIT_") || key.starts_with("GCM_") {
                command.env_remove(&name);
            }
        }
        let mut child = command
            .arg("--semctx-mcp-native-preview")
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("NO_COLOR", "1")
            .env("SEMCTX_ROOT", root)
            .env("PATH", git_path)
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

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        )
        .unwrap();
        self.replies.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    fn notify(&mut self, method: &str, params: Value) {
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc": "2.0", "method": method, "params": params})
        )
        .unwrap();
    }

    fn call_verify(&mut self, id: u64, root: &Path, git_diff: Option<&str>) -> Value {
        let mut args = json!({ "repositoryRoot": root.to_str().unwrap() });
        if let Some(diff) = git_diff {
            args["gitDiff"] = json!(diff);
        }
        let reply = self.request(
            id,
            "tools/call",
            json!({ "name": "semctx_verify_change", "arguments": args }),
        );
        reply["result"].clone()
    }

    fn finish(mut self) {
        drop(self.child.stdin.take());
        let output = self.child.wait_with_output().unwrap();
        self.reader.join().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
}

fn check_mode(staged: bool) {
    let temporary = tempfile::tempdir().unwrap();
    let scratch = temporary.path().canonicalize().unwrap();
    let root = scratch.join("fixture");
    let git_path = scratch.join("git-bin");
    let workspace = root.join(".semctx");
    let python = root.join("service.py");
    let ignore = root.join(".gitignore");
    let git_config = scratch.join("gitconfig");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir(&git_path).unwrap();
    let git_binary = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("git"))
        .find(|p| p.is_file())
        .unwrap();
    std::os::unix::fs::symlink(git_binary.canonicalize().unwrap(), git_path.join("git")).unwrap();
    fs::write(&git_config, "").unwrap();
    fs::write(workspace.join("config.json"), CONFIG).unwrap();

    let run = |exe: &Path, args: &[&str]| -> Output {
        let mut command = Command::new(exe);
        for (name, _) in std::env::vars_os() {
            let key = name.to_string_lossy().to_ascii_uppercase();
            if key == "GIT" || key.starts_with("GIT_") || key.starts_with("GCM_") {
                command.env_remove(&name);
            }
        }
        command
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("NO_COLOR", "1")
            .env("PATH", &git_path)
            .args(args)
            .output()
            .unwrap()
    };
    let git = |args: &[&str]| -> String {
        let out = run(&git_path.join("git"), args);
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let native = |args: &[&str]| run(Path::new(env!("CARGO_BIN_EXE_semctx")), args);
    let retained = || -> (BTreeMap<String, Vec<u8>>, Vec<String>) {
        let bytes = [
            workspace.join("semctx.db"),
            workspace.join("verification-state.json"),
            root.join(".git/index"),
            python.clone(),
            ignore.clone(),
        ]
        .into_iter()
        .map(|p| (p.to_string_lossy().into_owned(), fs::read(p).unwrap()))
        .collect();
        let mut entries: Vec<_> = fs::read_dir(&workspace)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        (bytes, entries)
    };

    let original = "def service(value):\n    return value\n";
    let replacement = original.replace("return value", "return value + 1");

    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    fs::write(&ignore, ".semctx/\n# Initial configuration\n").unwrap();
    fs::write(
        &python,
        original.replace("return value", "return value * 7"),
    )
    .unwrap();
    git(&["add", "-f", ".gitignore", "service.py"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "initial",
    ]);
    fs::write(&ignore, ".semctx/\n").unwrap();
    fs::write(&python, original).unwrap();
    git(&["add", ".gitignore", "service.py"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "simplify service",
    ]);
    let clean_rec = native(&["index", "--record", "--json"]);
    assert!(clean_rec.status.success(), "{clean_rec:?}");
    fs::write(&python, &replacement).unwrap();
    if staged {
        git(&["add", "service.py"]);
    }
    let dirty_rec = native(&["index", "--record", "--json"]);
    assert!(dirty_rec.status.success(), "{dirty_rec:?}");

    for protocol in ["2024-11-05", "2026-07-28"] {
        let mut preview = McpPreview::start(&root, &git_path, &git_config);
        let init = preview.request(
            0,
            "initialize",
            json!({"protocolVersion": protocol, "capabilities": {}, "clientInfo": {"name": "semctx-mcp-provided-python", "version": "0.1.0"}}),
        );
        assert!(init.get("result").is_some(), "{init}");
        preview.notify("notifications/initialized", json!({}));

        let patch = git(&[
            "diff",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
            "--",
        ]);
        let known = retained();
        let mut id = 1;
        for git_diff in [
            None,
            Some(""),
            Some("\u{00a0}\n\u{feff}\u{2002}"),
            Some(patch.as_str()),
        ] {
            let res = preview.call_verify(id, &root, git_diff);
            id += 1;
            let report = &res["structuredContent"];
            let is_exact = git_diff == Some(patch.as_str());
            assert_eq!(report["head"], if is_exact { "(provided)" } else { "HEAD" });
            assert_eq!(report["verdict"], if is_exact { "BLOCK" } else { "WARN" });
            if is_exact {
                assert!(report.get("coChangedFiles").is_none());
                assert!(res.to_string().contains("SOURCE_IDENTITY_ABSENT"));
            } else {
                assert_eq!(
                    report["coChangedFiles"],
                    json!([{ "file": "service.py", "coChanged": [{ "file": ".gitignore", "commits": 2 }] }])
                );
            }
            assert_eq!(retained(), known);
        }

        for bad_diff in [
            patch.trim_end().to_owned(),
            format!("{patch}\n"),
            patch.replace('\n', "\r\n"),
            patch.replace("+ 1", "+ 2"),
        ] {
            let refused = preview.call_verify(id, &root, Some(&bad_diff));
            id += 1;
            assert_eq!(refused["isError"], true, "{refused}");
            assert!(refused.get("structuredContent").is_none());
            assert!(refused.to_string().contains("UNSUPPORTED"));
            assert_eq!(retained(), known);
        }

        fs::write(&python, replacement.replace("+ 1", "+ 2")).unwrap();
        let stale = retained();
        let different = git(&[
            "diff",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
            "--",
        ]);
        assert_ne!(different, patch);
        let refused = preview.call_verify(id, &root, Some(&different));
        assert_eq!(refused["isError"], true, "{refused}");
        assert!(refused.to_string().contains("UNSUPPORTED"));
        assert_eq!(retained(), stale);
        fs::write(&python, &replacement).unwrap();
        if staged {
            git(&["add", "service.py"]);
        }
        preview.finish();
    }
}

#[test]
fn provided_python_git_diff_reports_unbound_source_in_both_protocols_without_bun() {
    check_mode(false);
    check_mode(true);
}
