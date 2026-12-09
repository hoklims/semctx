#![cfg(all(windows, feature = "native-only"))]

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

#[test]
fn feedback_json_preview_works_without_touching_the_local_store_or_bun() {
    let temporary = tempfile::tempdir().unwrap();
    let scratch = semctx_index_publication::canonical_repository_path(temporary.path()).unwrap();
    let repo = scratch.join("fixture repository");
    let empty_path = scratch.join("no executables");
    let profile = scratch.join("fixture profile");
    fs::create_dir(&profile).unwrap();
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&empty_path).unwrap();

    let root = repo.to_str().unwrap();
    let workspace = repo.join(".semctx").join("feedback");
    let lock = workspace.join("records.json.lock");
    let records = workspace.join("records.json");
    let state = || {
        (
            fs::read(&records).ok(),
            fs::read(&lock).ok(),
            fs::read_dir(&repo).unwrap().count(),
            fs::read_dir(&workspace).map(|entries| entries.count()).ok(),
            fs::read_dir(&empty_path).unwrap().count(),
            fs::read_dir(&profile).unwrap().count(),
        )
    };
    let native = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&repo)
            .env("NO_COLOR", "1")
            .env_remove("FORCE_COLOR")
            .env("HOME", &profile)
            .env("USERPROFILE", &profile)
            .env("APPDATA", &profile)
            .env("LOCALAPPDATA", &profile)
            .env("PATH", &empty_path)
            .args(arguments)
            .output()
            .unwrap()
    };
    let flag = "--windows-feedback-preview";
    let check_variant = |command: &[&str], code, explicit, json| {
        let before = state();
        let mut arguments = [&["feedback"][..], command].concat();
        if explicit {
            arguments.extend_from_slice(&["--root", root]);
        }
        if json {
            arguments.push("--json");
        }
        let got = native(&[arguments.as_slice(), &[flag]].concat());
        assert_eq!(got.status.code(), Some(code), "{command:?} {got:?}");
        if code == 0 {
            assert!(got.stderr.is_empty(), "{command:?} {got:?}");
        } else {
            assert!(!got.stderr.is_empty(), "{command:?} {got:?}");
        }
        assert_eq!(state(), before);
        if cfg!(target_arch = "x86_64")
            && (cfg!(feature = "windows-feedback-read-preview") || command == ["list"] && json)
        {
            let ordinary = native(&arguments);
            assert_eq!(
                ordinary.status.code(),
                Some(code),
                "{arguments:?} {ordinary:?}"
            );
            assert_eq!(ordinary.stdout, got.stdout, "{arguments:?}");
            assert_eq!(ordinary.stderr, got.stderr, "{arguments:?}");
            assert_eq!(state(), before);
        }
        got
    };
    let check = |command: &[&str], code| {
        for explicit in [false, true] {
            let text = check_variant(command, code, explicit, false);
            if code != 0 {
                assert!(text.stdout.is_empty(), "{command:?} {text:?}");
            }
        }
        check_variant(command, code, false, true);
        check_variant(command, code, true, true)
    };
    assert_eq!(check(&["list"], 0).stdout, b"{\n  \"records\": []\n}\n");
    let empty_text = check_variant(&["list"], 0, false, false);
    assert!(String::from_utf8_lossy(&empty_text.stdout).contains("none"));
    let missing = check(&["show", "missing"], 1);
    assert!(missing.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&missing.stderr)
            .contains("[INVALID_TASK_INPUT] feedback record was not found")
    );
    assert!(!repo.join(".semctx").exists());

    fs::create_dir_all(&workspace).unwrap();
    fs::write(&lock, "synthetic writer lock").unwrap();
    let identity = json!({
        "report":{"schemaVersion":1,"contentDigest":format!("sha256:{}","a".repeat(64))},
        "finding":{"index":1,"rule":"fixture","digest":format!("sha256:{}","b".repeat(64))},
        "source":{"base":null,"head":"fictitious","range":null}
    });
    let id = semctx_canonical::digest_canonical(&identity)
        .unwrap()
        .replace("sha256:", "fb:");
    let mut record = json!({
        "schemaVersion":1,"recordId":id,
        "report":identity["report"],"finding":identity["finding"],"source":identity["source"],
        "outcome":"useful","note":"FICTITIOUS PRIVATE NOTE",
        "recordedAt":"2026-04-04T07:15:00.123900Z","updatedAt":"2026-04-04T07:15:00.123400Z",
    });
    fs::write(
        &records,
        json!({"schemaVersion":1,"records":[record]}).to_string(),
    )
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&check(&["show", &id], 0).stdout).unwrap(),
        json!({"record":record}),
    );
    let shown_text = check_variant(&["show", &id], 0, false, false);
    assert!(String::from_utf8_lossy(&shown_text.stdout).contains(&id));
    assert!(String::from_utf8_lossy(&shown_text.stdout).contains("FICTITIOUS PRIVATE NOTE"));
    let list_json = check(&["list"], 0);
    assert_eq!(
        serde_json::from_slice::<Value>(&list_json.stdout).unwrap(),
        json!({"records":[record]}),
    );
    assert!(check(&["show", "missing"], 1).stdout.is_empty());
    assert!(check(&["show"], 1).stdout.is_empty());

    let before = state();
    for args in [
        &["feedback", "list", "--json=false", "--root", root][..],
        &["feedback", "list", "--json=true", "--root", root],
        &["feedback", "list", "--json", "--json", "--root", root],
        &[
            "feedback",
            "list",
            "--json",
            "--output",
            "report.json",
            "--root",
            root,
        ],
        &["feedback", "show", &id, "--json", "--json", "--root", root],
        &["feedback", "show", &id, "--root", root, "--root", root],
        &["feedback", "show", &id, "--root", "relative"],
        &["feedback", "show", &id, "--json=true", "--root", root],
        &["feedback", "show", &id, "--json=false", "--root", root],
        &["feedback", "show", &id, "extra", "--root", root],
        &[
            "feedback",
            "show",
            &id,
            "--root",
            root,
            "--output",
            "report.json",
        ],
        &["feedback", "list", "--json", "--root", flag],
        &["feedback", "list", "--json=false", flag],
        &["feedback", "list", "--json=false", "--root", root, flag],
        &["feedback", "remove", &id, "--json", "--root", root, flag],
        &["feedback", "export", "--json", "--root", root, flag],
    ] {
        let held = native(args);
        assert_eq!(held.status.code(), Some(2), "{args:?} {held:?}");
        assert!(held.stdout.is_empty(), "{args:?}");
        assert_eq!(state(), before);
    }

    if !cfg!(feature = "windows-feedback-read-preview") {
        for args in [
            &["feedback", "show", &id, "--json", "--root", root][..],
            &["feedback", "list", "--root", root],
        ] {
            let held = native(args);
            assert_eq!(held.status.code(), Some(2), "{args:?} {held:?}");
            assert!(held.stdout.is_empty(), "{args:?}");
            assert_eq!(state(), before);
        }
    }

    record["recordId"] = json!(format!("fb:{}", "0".repeat(64)));
    for malformed in [
        b"{FICTITIOUS MALFORMED PRIVATE INPUT".to_vec(),
        json!({"schemaVersion":1,"records":[record]})
            .to_string()
            .into_bytes(),
    ] {
        fs::write(&records, malformed).unwrap();
        for argv in [&["list"][..], &["show", &id][..]] {
            let refused = check(argv, 1);
            let details: Value = serde_json::from_slice(&refused.stdout).unwrap();
            assert_eq!(details, json!({"path":records}));
            assert!(!String::from_utf8_lossy(&refused.stderr).contains("FICTITIOUS"));
        }
    }
}

#[test]
fn feedback_json_preview_refuses_a_workspace_junction_without_exposing_its_target() {
    let temporary = tempfile::tempdir().unwrap();
    let scratch = semctx_index_publication::canonical_repository_path(temporary.path()).unwrap();
    let repo = scratch.join("fixture repository");
    let sibling = scratch.join("sibling repository");
    let sibling_workspace = sibling.join(".semctx");
    let sibling_feedback = sibling_workspace.join("feedback");
    let sibling_records = sibling_feedback.join("records.json");
    let junction = repo.join(".semctx");
    let profile = scratch.join("fixture profile");
    let empty_path = scratch.join("no executables");
    let sentinel = b"FICTITIOUS PRIVATE INPUT BEHIND A JUNCTION";
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&profile).unwrap();
    fs::create_dir(&empty_path).unwrap();
    fs::create_dir_all(&sibling_feedback).unwrap();
    fs::write(&sibling_records, sentinel).unwrap();

    let created = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&junction)
        .arg(&sibling_workspace)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    for preview in [true, false] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_semctx"));
        command
            .current_dir(&repo)
            .env("HOME", &profile)
            .env("USERPROFILE", &profile)
            .env("APPDATA", &profile)
            .env("LOCALAPPDATA", &profile)
            .env("PATH", &empty_path)
            .args(["feedback", "list", "--json", "--root"])
            .arg(&repo);
        if preview {
            command.arg("--windows-feedback-preview");
        }
        let result = command.output().unwrap();
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
        assert_eq!(
            result.stderr,
            b"semctx: command or repository outside native preview scope\n",
        );
        assert_eq!(fs::read(&sibling_records).unwrap(), sentinel);
    }
    #[cfg(feature = "windows-feedback-read-preview")]
    for arguments in [
        &["feedback", "list"][..],
        &["feedback", "show", "missing"],
        &["feedback", "show", "missing", "--json"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&repo)
            .env("PATH", &empty_path)
            .args(arguments)
            .arg("--root")
            .arg(&repo)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{arguments:?} {result:?}");
        assert!(result.stdout.is_empty());
        assert_eq!(fs::read(&sibling_records).unwrap(), sentinel);
    }
    fs::remove_dir(&junction).unwrap();

    assert_eq!(fs::read(&sibling_records).unwrap(), sentinel);
    assert_eq!(fs::read_dir(&sibling).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&sibling_workspace).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&sibling_feedback).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&repo).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&profile).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&empty_path).unwrap().count(), 0);
}
