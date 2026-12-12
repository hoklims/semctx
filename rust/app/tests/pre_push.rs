#![cfg(any(unix, windows))]

use semctx_verification_state_native::{capture_clean_git_state, publish_first};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(root: &Path, message: &str) -> String {
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            message,
            "--allow-empty",
        ],
    );
    git(root, &["rev-parse", "HEAD"])
}

fn hook(root: &Path, input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .args(["verify", "hook", "pre-push", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn proof(root: &Path, verdict: &str) {
    let state = capture_clean_git_state(root).unwrap();
    publish_first(
        root,
        &json!({
            "before": state, "after": state, "analyzedSourceHash": state["analyzedSourceHash"],
            "verdict": verdict, "recordedAt": "2026-01-01T10:00:00.000Z",
        })
        .to_string(),
    )
    .unwrap();
}

#[test]
fn defaults_only_an_empty_stream_to_head_and_checks_every_explicit_tree() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir(root.join(".semctx")).unwrap();
    std::fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    std::fs::write(root.join("file.sql"), "create table a (id int);\n").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["config", "core.autocrlf", "false"]);
    git(root, &["add", "--", ".gitignore", "file.sql"]);
    let verified = commit(root, "verified");
    let zero = "0".repeat(verified.len());
    proof(root, "WARN");
    let same_tree = commit(root, "different commit with the same tree");
    assert_ne!(same_tree, verified);
    let current = hook(root, "\r\n\u{a0}\t\n");
    assert_eq!(current.status.code(), Some(0), "{current:?}");
    assert!(
        String::from_utf8(current.stdout)
            .unwrap()
            .contains(&format!("HEAD {same_tree}"))
    );
    let valid_ref = format!("refs/heads/main\t{verified} refs/heads/main {zero}\r\n");
    let good = hook(root, &valid_ref);
    assert_eq!(good.status.code(), Some(0), "{good:?}");
    let bare_tree = git(root, &["rev-parse", "HEAD^{tree}"]);

    std::fs::write(root.join("file.sql"), "create table changed (id int);\n").unwrap();
    git(root, &["add", "--", "file.sql"]);
    let new = commit(root, "changed");
    let before = std::fs::read(root.join(".semctx/verification-state.json")).unwrap();
    for (input, message) in [
        (
            format!("{valid_ref}refs/heads/changed {new} refs/heads/changed {zero}\n"),
            "does not materialize",
        ),
        (
            format!("refs/heads/tree {bare_tree} refs/heads/tree {zero}\n"),
            "not a commit",
        ),
        (
            format!("(delete) {zero} refs/heads/main {verified}\n"),
            "REF_DELETION",
        ),
        ("bad ref line\n".to_owned(), "INVALID_TASK_INPUT"),
    ] {
        let refusal = hook(root, &input);
        assert_eq!(refusal.status.code(), Some(1), "{refusal:?}");
        assert!(String::from_utf8(refusal.stderr).unwrap().contains(message));
        assert_eq!(
            std::fs::read(root.join(".semctx/verification-state.json")).unwrap(),
            before
        );
    }

    let state_path = root.join(".semctx/verification-state.json");
    std::fs::remove_file(&state_path).unwrap();
    let missing = hook(root, &valid_ref);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(
        String::from_utf8(missing.stderr)
            .unwrap()
            .contains("NO_PROOF")
    );
    std::fs::write(&state_path, "{}").unwrap();
    let malformed = hook(root, &valid_ref);
    assert_eq!(malformed.status.code(), Some(1), "{malformed:?}");
    assert!(
        String::from_utf8(malformed.stderr)
            .unwrap()
            .contains("PROOF_UNREADABLE")
    );
    std::fs::remove_file(&state_path).unwrap();
    proof(root, "BLOCK");
    let blocked = hook(root, "");
    assert_eq!(blocked.status.code(), Some(3), "{blocked:?}");
    assert!(String::from_utf8(blocked.stderr).unwrap().contains("BLOCK"));

    if cfg!(feature = "native-only") {
        git(root, &["replace", &verified, &new]);
        let replacement = hook(root, &valid_ref);
        assert_eq!(replacement.status.code(), Some(2), "{replacement:?}");
    }
}
