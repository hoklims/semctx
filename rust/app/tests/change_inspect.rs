#![cfg(all(any(unix, windows), feature = "native-only"))]

use serde_json::json;
use std::fs;
use std::process::Command;

#[test]
fn change_inspect_normalizes_ids_and_prefers_the_working_contract_without_writes() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let versioned = root.join(".semctx/semantic/changes/change.account.sem");
    let working = root.join(".semctx/working/active-change.sem");
    fs::create_dir_all(versioned.parent().unwrap()).unwrap();
    fs::create_dir_all(working.parent().unwrap()).unwrap();
    fs::write(
        &versioned,
        "change change.account\n  statement: Versioned proposal\n  status: draft\n",
    )
    .unwrap();
    let state = || {
        (
            fs::read(&versioned).ok(),
            fs::read(&working).ok(),
            fs::read_dir(root.join(".semctx")).unwrap().count(),
        )
    };
    let run = |args: &[&str], code, stderr: &str| {
        let before = state();
        let actual = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(root)
            .env("NO_COLOR", "1")
            .env("PATH", "")
            .args(["change", "inspect"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(actual.stderr, stderr.as_bytes(), "{args:?}");
        assert_eq!(state(), before);
        String::from_utf8(actual.stdout).unwrap()
    };
    for args in [
        ["account", "--json"],
        ["empty.account", "--json"],
        ["account.empty", "--json"],
    ] {
        let contract: serde_json::Value = serde_json::from_str(&run(&args, 0, "")).unwrap();
        assert_eq!(
            contract,
            json!({
                "id":"change.account","statement":"Versioned proposal","lifecycle":"draft","provenance":"author",
                "sourceRefs":[{"file":".semctx/semantic/changes/change.account.sem","line":1}],
                "serves":[],"preserves":[],"requiresEvidence":[],"openUnknowns":[],"repositoryLinks":[],"tags":[]
            })
        );
    }
    for (args, message) in [
        (
            vec!["missing", "--json"],
            "no change contract \"change.missing\"",
        ),
        (vec!["Empty"], "no change contract \"change.unnamed\""),
        (vec!["change.empty"], "no change contract \"change.empty\""),
        (
            vec!["account..retry"],
            "no change contract \"change.account.retry\"",
        ),
        (
            vec!["change.account..retry"],
            "no change contract \"change.account..retry\"",
        ),
        (
            vec!["change..account"],
            "[INVALID_TASK_INPUT] invalid change id: change..account",
        ),
        (
            vec!["change.account."],
            "[INVALID_TASK_INPUT] invalid change id: change.account.",
        ),
        (
            vec!["goal.account"],
            "[INVALID_TASK_INPUT] invalid change id: goal.account",
        ),
        (
            vec![],
            "[INVALID_TASK_INPUT] usage: semctx change inspect <id>",
        ),
    ] {
        assert!(
            run(&args, 1, &format!("ERROR {message}\n")).is_empty(),
            "{args:?}"
        );
    }
    fs::write(&working, "change change.account\n  statement: Working revision\n  status: active\n  serves: goal.z\n  serves: goal.a\n  file: readme.md\n  tag: z\n  tag: a\n").unwrap();
    let overlay: serde_json::Value =
        serde_json::from_str(&run(&["Account", "--json"], 0, "")).unwrap();
    assert_eq!(
        overlay,
        json!({
            "id":"change.account","statement":"Working revision","lifecycle":"active","provenance":"author",
            "sourceRefs":[{"file":"working/active-change.sem","line":1}],
            "serves":["goal.z","goal.a"],"preserves":[],"requiresEvidence":[],"openUnknowns":[],
            "repositoryLinks":[{"kind":"file","ref":"readme.md"}],"tags":["z","a"]
        })
    );
    assert_eq!(
        run(&["change.account"], 0, ""),
        "\nchange.account\nΔ change.account  [active]\n  statement: Working revision\n  → serves goal.a\n  → serves goal.z\n  ↳ link file:readme.md\n  # a, z\n"
    );
    fs::write(&working, "# no active contract\n").unwrap();
    #[cfg(unix)]
    let current_root = root.canonicalize().unwrap();
    #[cfg(windows)]
    let current_root = root.to_path_buf();
    for (args, path) in [
        (
            vec!["account", "--json"],
            current_root
                .join(".semctx")
                .join("working")
                .join("active-change.sem"),
        ),
        (
            vec!["account", "--root", "."],
            std::path::PathBuf::from(".semctx")
                .join("working")
                .join("active-change.sem"),
        ),
        (
            vec!["account", "--root", root.to_str().unwrap()],
            root.join(".semctx")
                .join("working")
                .join("active-change.sem"),
        ),
    ] {
        let invalid: serde_json::Value = serde_json::from_str(&run(
            &args,
            1,
            "ERROR [CONFIG_INVALID] active-change pointer is malformed\n",
        ))
        .unwrap();
        assert_eq!(
            invalid,
            json!({"path":path,"state":"invalid","diagnostics":[]})
        );
    }
}
