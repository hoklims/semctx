#![cfg(all(windows, feature = "native-only"))]

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn plugin_status_matches_bun_for_two_absent_hosts_on_a_controlled_windows_path() {
    let temporary = tempfile::tempdir().unwrap();
    let fixture = semctx_index_publication::canonical_repository_path(temporary.path()).unwrap();
    let root = fixture.join("repository");
    let bin = fixture.join("commands");
    let home = fixture.join("home");
    for directory in [&root, &bin, &home] {
        fs::create_dir(directory).unwrap();
    }
    let tool = Command::new("bun")
        .args(["-p", "JSON.stringify([process.execPath, Bun.which('git')])"])
        .output()
        .unwrap();
    assert!(tool.status.success(), "{tool:?}");
    let [bun, git]: [String; 2] = serde_json::from_slice(&tool.stdout).unwrap();
    let git_path = Path::new(&git);
    let git_directory =
        semctx_index_publication::canonical_repository_path(git_path.parent().unwrap()).unwrap();
    let path = std::env::join_paths([&bin, &git_directory]).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new(git_path)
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
    let reference = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/cli/src/index.ts");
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
            .env("BUN_RUNTIME_TRANSPILER_CACHE_PATH", "0")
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
    let capabilities = run(
        &mut Command::new(&bun),
        &[
            "-p",
            "JSON.stringify(['bun', 'codex', 'claude'].map((name) => Bun.which(name)))",
        ],
    );
    assert!(capabilities.status.success(), "{capabilities:?}");
    assert_eq!(
        serde_json::from_slice::<[Option<String>; 3]>(&capabilities.stdout).unwrap(),
        [None, None, None],
    );
    let native = |args: &[&str]| run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), args);
    let compare = |args: &[&str], code| {
        let before = state();
        let wanted = run(Command::new(&bun).arg(&reference), args);
        let got = native(args);
        assert_eq!(wanted.status.code(), Some(code), "{args:?} {wanted:?}");
        assert_eq!(got.status.code(), Some(code), "{args:?} {got:?}");
        assert_eq!(got.stdout, wanted.stdout, "{args:?}");
        assert_eq!(got.stderr, wanted.stderr, "{args:?}");
        assert_eq!(state(), before);
        got.stdout
    };
    for scope in ["--host=all", "--host=codex", "--host=claude", "--host=auto"] {
        compare(&["plugin-status", "--json", scope], 3);
    }
    let report: serde_json::Value = serde_json::from_slice(&compare(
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
    compare(&["plugin-status", "--json", "--host=omp"], 1);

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
