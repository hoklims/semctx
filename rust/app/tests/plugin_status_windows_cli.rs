#![cfg(all(windows, feature = "native-only"))]

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn plugin_status_reports_two_absent_hosts_on_a_controlled_windows_path() {
    let temporary = tempfile::tempdir().unwrap();
    let fixture = semctx_index_publication::canonical_repository_path(temporary.path()).unwrap();
    let root = fixture.join("repository");
    let bin = fixture.join("commands");
    let home = fixture.join("home");
    for directory in [&root, &bin, &home] {
        fs::create_dir(directory).unwrap();
    }
    let git_path = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|directory| directory.join("git.exe"))
        .find(|candidate| candidate.is_file())
        .unwrap();
    let git_directory =
        semctx_index_publication::canonical_repository_path(git_path.parent().unwrap()).unwrap();
    for executable in [
        "bun.exe",
        "bun.cmd",
        "bun.bat",
        "codex.exe",
        "codex.cmd",
        "codex.bat",
        "claude.exe",
        "claude.cmd",
        "claude.bat",
    ] {
        assert!(!git_directory.join(executable).exists(), "{executable}");
    }
    let path = std::env::join_paths([&bin, &git_directory]).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new(&git_path)
            .current_dir(&root)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "--allow-empty",
        "-qm",
        "ordinary Windows repository",
    ]);
    let state = || {
        (
            fs::read(root.join(".git/config")).unwrap(),
            fs::read(root.join(".git/HEAD")).unwrap(),
            fs::read(root.join(".git/index")).ok(),
            fs::read_dir(&root).unwrap().count(),
            fs::read_dir(&home).unwrap().count(),
        )
    };
    let run = |cmd: &mut Command, args: &[&str]| {
        cmd.current_dir(&root)
            .env("NO_COLOR", "1")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("CODEX_HOME", home.join("codex"))
            .env("CLAUDE_CONFIG_DIR", home.join("claude"))
            .env("PATH", &path)
            .env("PATHEXT", ".COM;.EXE;.BAT;.CMD")
            .args(args)
            .output()
            .unwrap()
    };
    let native = |args: &[&str]| run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), args);
    let check = |args: &[&str], code| {
        let before = state();
        let got = native(args);
        assert_eq!(got.status.code(), Some(code), "{args:?} {got:?}");
        if code == 3 {
            assert!(got.stderr.is_empty(), "{args:?} {got:?}");
        } else {
            assert!(!got.stderr.is_empty(), "{args:?} {got:?}");
        }
        assert_eq!(state(), before);
        got.stdout
    };
    for scope in ["--host=all", "--host=codex", "--host=claude", "--host=auto"] {
        let report: serde_json::Value =
            serde_json::from_slice(&check(&["plugin-status", "--json", scope], 3)).unwrap();
        assert_eq!(report["schemaVersion"], 2);
        assert_eq!(report["kind"], "plugin_delivery_status");
        assert_eq!(report["verdict"], "UNKNOWN");
        assert_eq!(report["delivery"], "UNKNOWN");
        assert_eq!(report["publicRelease"]["authority"], "absent");
        match scope {
            "--host=all" => {
                assert_eq!(report["hosts"]["codex"]["reasons"][0], "HOST_NOT_DETECTED");
                assert_eq!(report["hosts"]["claude"]["reasons"][0], "HOST_NOT_DETECTED");
            }
            "--host=codex" => {
                assert_eq!(report["hosts"]["codex"]["reasons"][0], "HOST_NOT_DETECTED");
                assert_eq!(report["hosts"]["claude"]["requested"], false);
            }
            "--host=claude" => {
                assert_eq!(report["hosts"]["codex"]["requested"], false);
                assert_eq!(report["hosts"]["claude"]["reasons"][0], "HOST_NOT_DETECTED");
            }
            _ => {
                assert_eq!(report["hosts"]["codex"]["requested"], false);
                assert_eq!(report["hosts"]["claude"]["requested"], false);
            }
        }
    }
    let report: serde_json::Value = serde_json::from_slice(&check(
        &[
            "plugin-status",
            "--json",
            "--host=all",
            "--root",
            root.to_str().unwrap(),
        ],
        3,
    ))
    .unwrap();
    assert_eq!(report["hosts"]["codex"]["reasons"][0], "HOST_NOT_DETECTED");
    assert_eq!(report["hosts"]["claude"]["reasons"][0], "HOST_NOT_DETECTED");
    assert!(report["hosts"]["codex"]["marketplace"]["configured"].is_null());
    assert_eq!(report["publicRelease"]["authority"], "absent");
    let invalid: serde_json::Value =
        serde_json::from_slice(&check(&["plugin-status", "--json", "--host=omp"], 1)).unwrap();
    assert_eq!(invalid, serde_json::json!({ "host": "omp" }));

    let alias = fixture.join("linked-project");
    let junction = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&alias)
        .arg(&root)
        .output()
        .unwrap();
    assert!(junction.status.success(), "{junction:?}");
    let alias_result = native(&["plugin-status", "--json", "--root", alias.to_str().unwrap()]);
    assert_eq!(alias_result.status.code(), Some(2), "{alias_result:?}");
    assert!(alias_result.stdout.is_empty());

    let malformed = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(&root)
        .env("PATH", &path)
        .env("PATHEXT", ".EXE;..\\CMD")
        .args(["plugin-status", "--json"])
        .output()
        .unwrap();
    assert_eq!(malformed.status.code(), Some(2), "{malformed:?}");
    assert!(malformed.stdout.is_empty());

    let marker = root.join("unexpected-host-call");
    fs::write(
        bin.join("CoDeX.CmD"),
        "@echo called > unexpected-host-call\r\n",
    )
    .unwrap();
    let before = state();
    for args in [
        &["plugin-status", "--json", "--host=all"][..],
        &[
            "plugin-status",
            "--json",
            "--root",
            r"\\invalid.example\share",
        ],
    ] {
        let refused = native(args);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(refused.stdout.is_empty());
    }
    assert_eq!(state(), before);
    assert!(!marker.exists());
}
