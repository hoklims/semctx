#![cfg(all(unix, feature = "native-only"))]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
fn plugin_status_matches_bun_when_hosts_are_absent_without_writing_delivery_state() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("repo");
    let bin = temporary.path().join("bin");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&bin).unwrap();
    let git_executable = ["/usr/bin/git", "/bin/git"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .unwrap();
    std::os::unix::fs::symlink(git_executable, bin.join("git")).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new(git_executable)
            .current_dir(&root)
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
        "ordinary",
    ]);
    let reference = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let bun = Command::new("bun")
        .args(["-p", "process.execPath"])
        .output()
        .unwrap();
    assert!(bun.status.success());
    let bun = String::from_utf8(bun.stdout).unwrap();
    let state = || {
        (
            fs::read(root.join(".git/config")).unwrap(),
            fs::read(root.join(".git/HEAD")).unwrap(),
            fs::read_dir(&root).unwrap().count(),
            fs::read_dir(temporary.path()).unwrap().count(),
        )
    };
    let run = |cmd: &mut Command, args: &[&str]| {
        cmd.current_dir(&root)
            .env("NO_COLOR", "1")
            .env("PATH", &bin)
            .args(["plugin-status"])
            .args(args)
            .output()
            .unwrap()
    };
    let compare = |args: &[&str], code| {
        let before = state();
        let wanted = run(Command::new(bun.trim()).arg(&reference), args);
        let got = run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), args);
        assert_eq!(wanted.status.code(), Some(code), "{args:?} {wanted:?}");
        assert_eq!(got.status.code(), Some(code), "{args:?} {got:?}");
        assert_eq!(got.stdout, wanted.stdout, "{args:?}");
        assert_eq!(got.stderr, wanted.stderr, "{args:?}");
        assert_eq!(state(), before);
        got.stdout
    };
    let report: serde_json::Value = serde_json::from_slice(&compare(&["--json"], 3)).unwrap();
    assert_eq!(report["hosts"]["claude"]["requested"], false);
    assert_eq!(report["repository"]["conveysDelivery"], false);
    compare(&["--host=all"], 3);
    compare(&["--host=codex", "--json"], 3);
    compare(&["--host=claude", "--json"], 3);
    compare(&["--host"], 1);
    compare(&["--host=other"], 1);

    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/hoklims/semctx.git",
    ]);
    let report: serde_json::Value =
        serde_json::from_slice(&compare(&["--host=all", "--json"], 3)).unwrap();
    assert_eq!(
        report["publicRelease"]["reasons"][0],
        "PUBLIC_RELEASE_REF_ABSENT"
    );

    git(&["update-ref", "refs/remotes/origin/stable", "HEAD"]);
    let before = state();
    let mirror = run(
        &mut Command::new(env!("CARGO_BIN_EXE_semctx")),
        &["--host=all", "--json"],
    );
    assert_eq!(mirror.status.code(), Some(2));
    assert!(mirror.stdout.is_empty());
    assert_eq!(state(), before);
    git(&["update-ref", "-d", "refs/remotes/origin/stable"]);

    let sentinel = root.join("unexpected-host-call");
    let host = bin.join("codex");
    fs::write(&host, "#!/bin/sh\n: > unexpected-host-call\n").unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    let before = state();
    let result = run(
        Command::new(env!("CARGO_BIN_EXE_semctx")).env_remove("CODEX_HOME"),
        &["--host=codex", "--json"],
    );
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    assert!(!sentinel.exists());
    assert_eq!(state(), before);
}

#[test]
fn plugin_status_matches_bun_for_a_detected_claude_with_an_empty_explicit_profile() {
    let temporary = tempfile::tempdir().unwrap();
    let fixture = temporary.path().canonicalize().unwrap();
    let profile = fixture.join("profile");
    let home = fixture.join("home");
    let root = fixture.join("project");
    let bin = fixture.join("bin");
    for folder in [&profile, &home, &root, &bin] {
        fs::create_dir(folder).unwrap();
    }
    std::os::unix::fs::symlink("/usr/bin/git", bin.join("git")).unwrap();
    let sentinel = root.join("unexpected-host-call");
    let host = bin.join("claude");
    fs::write(&host, "#!/bin/sh\n: > unexpected-host-call\n").unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    let entry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let bun = Command::new("bun")
        .args(["-p", "process.execPath"])
        .output()
        .unwrap();
    assert!(bun.status.success());
    let bun = String::from_utf8(bun.stdout).unwrap();
    let run = |cmd: &mut Command, args: &[&str]| {
        cmd.current_dir(&root)
            .env("HOME", &home)
            .env("BUN_RUNTIME_TRANSPILER_CACHE_PATH", "0")
            .env("CLAUDE_CONFIG_DIR", &profile)
            .env("NO_COLOR", "1")
            .env("PATH", &bin)
            .arg("plugin-status")
            .args(args)
            .output()
            .unwrap()
    };
    let state = || [&profile, &home, &root].map(|path| fs::read_dir(path).unwrap().count());
    let before = state();
    for args in [
        &["--host=claude", "--json"][..],
        &["--host=all", "--json"],
        &["--json"],
        &["--host=claude"],
    ] {
        let expected = run(Command::new(bun.trim()).arg(&entry), args);
        let actual = run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), args);
        assert_eq!(expected.status.code(), Some(3), "{expected:?}");
        assert_eq!(actual.status.code(), Some(3), "{actual:?}");
        assert_eq!(actual.stdout, expected.stdout, "{args:?}");
        assert_eq!(actual.stderr, expected.stderr, "{args:?}");
        assert_eq!(state(), before);
        assert!(!sentinel.exists());
    }
    fs::create_dir(profile.join("plugins")).unwrap();
    fs::write(profile.join("plugins/known_marketplaces.json"), "{}").unwrap();
    let before = state();
    let refuse = run(
        &mut Command::new(env!("CARGO_BIN_EXE_semctx")),
        &["--host=claude", "--json"],
    );
    assert_eq!(refuse.status.code(), Some(2));
    assert!(refuse.stdout.is_empty());
    assert_eq!(state(), before);
    assert!(!sentinel.exists());

    fs::remove_dir_all(profile.join("plugins")).unwrap();
    let git = bin.join("git");
    fs::remove_file(&git).unwrap();
    fs::write(
        &git,
        "#!/bin/sh\n/bin/mkdir -p \"$CLAUDE_CONFIG_DIR/plugins\"\nexec /usr/bin/git \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let during_read = run(
        &mut Command::new(env!("CARGO_BIN_EXE_semctx")),
        &["--host=claude", "--json"],
    );
    assert!(profile.join("plugins").is_dir());
    assert_eq!(during_read.status.code(), Some(2));
    assert!(during_read.stdout.is_empty());
    assert!(!sentinel.exists());
}

#[test]
fn plugin_status_matches_bun_for_a_detected_codex_at_the_observed_git_boundary() {
    let temporary = tempfile::tempdir().unwrap();
    let fixture = temporary.path().canonicalize().unwrap();
    let profile = fixture.join("profile");
    let home = fixture.join("home");
    let root = fixture.join("project");
    let bin = fixture.join("bin");
    for folder in [&profile, &home, &root, &bin] {
        fs::create_dir(folder).unwrap();
    }
    std::os::unix::fs::symlink("/usr/bin/git", bin.join("git")).unwrap();
    let host = bin.join("codex");
    let sentinel = root.join("unexpected-host-call");
    fs::write(&host, "#!/bin/sh\n: > unexpected-host-call\n").unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    let entry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let bun = Command::new("bun")
        .args(["-p", "process.execPath"])
        .output()
        .unwrap();
    assert!(bun.status.success());
    let bun = String::from_utf8(bun.stdout).unwrap();
    let run = |cmd: &mut Command, args: &[&str]| {
        cmd.current_dir(&root)
            .env("HOME", &home)
            .env("CODEX_HOME", &profile)
            .env("BUN_RUNTIME_TRANSPILER_CACHE_PATH", "0")
            .env("NO_COLOR", "1")
            .env("PATH", &bin)
            .arg("plugin-status")
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        &["--host=codex", "--json"][..],
        &["--host=all", "--json"],
        &["--json"],
        &["--host=codex"],
    ] {
        let expected = run(Command::new(bun.trim()).arg(&entry), args);
        let actual = run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), args);
        assert_eq!(expected.status.code(), Some(3), "{expected:?}");
        assert_eq!(actual.status.code(), Some(3), "{actual:?}");
        assert_eq!(actual.stdout, expected.stdout, "{args:?}");
        assert_eq!(actual.stderr, expected.stderr, "{args:?}");
        if args.contains(&"--json") {
            let report: serde_json::Value = serde_json::from_slice(&actual.stdout).unwrap();
            assert_eq!(report["hosts"]["codex"]["detected"], true);
            assert!(report["hosts"]["codex"]["marketplace"]["configured"].is_null());
            assert_eq!(report["hosts"]["codex"]["reasons"][0], "HOST_QUERY_FAILED");
        }
        assert!(
            [&profile, &home, &root]
                .into_iter()
                .all(|p| fs::read_dir(p).unwrap().next().is_none())
        );
        assert!(!sentinel.exists());
    }
    let git = Command::new("/usr/bin/git")
        .current_dir(&fixture)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(git.status.success(), "{git:?}");
    let ancestor = run(
        &mut Command::new(env!("CARGO_BIN_EXE_semctx")),
        &["--host=codex", "--json"],
    );
    assert_eq!(ancestor.status.code(), Some(2));
    assert!(ancestor.stdout.is_empty());
    assert!(!sentinel.exists());
    #[cfg(target_os = "linux")]
    {
        let initialized = Command::new("/usr/bin/git")
            .current_dir(&root)
            .args(["init", "-q"])
            .output()
            .unwrap();
        assert!(initialized.status.success(), "{initialized:?}");
        let before = fs::read(root.join(".git/HEAD")).unwrap();
        let args = ["--host=codex", "--json"];
        let actual = run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), &args);
        let has_system_profile = !fs::symlink_metadata("/etc/codex")
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        if has_system_profile {
            assert_eq!(actual.status.code(), Some(2), "{actual:?}");
            assert!(actual.stdout.is_empty());
            assert!(!sentinel.exists());
            assert_eq!(fs::read(root.join(".git/HEAD")).unwrap(), before);
            assert!(fs::read_dir(&profile).unwrap().next().is_none());
            assert!(fs::read_dir(&home).unwrap().next().is_none());
            return;
        }
        let expected = run(Command::new(bun.trim()).arg(&entry), &args);
        assert_eq!(expected.status.code(), Some(3), "{expected:?}");
        assert_eq!(actual.status.code(), Some(3), "{actual:?}");
        assert_eq!(actual.stdout, expected.stdout);
        assert_eq!(actual.stderr, expected.stderr);
        let report: serde_json::Value = serde_json::from_slice(&actual.stdout).unwrap();
        assert_eq!(report["hosts"]["codex"]["marketplace"]["configured"], false);
        assert!(report["hosts"]["codex"]["installed"]["installed"].is_null());
        assert_eq!(report["hosts"]["codex"]["session"]["status"], "unknown");
        assert!(!sentinel.exists());
        assert_eq!(fs::read(root.join(".git/HEAD")).unwrap(), before);
        assert!(fs::read_dir(&profile).unwrap().next().is_none());
        assert!(fs::read_dir(&home).unwrap().next().is_none());

        for name in [".agents", ".claude-plugin", ".cursor-plugin"] {
            let authority = home.join(name);
            fs::create_dir(&authority).unwrap();
            let declined = run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), &args);
            assert_eq!(declined.status.code(), Some(2));
            assert!(declined.stdout.is_empty());
            assert!(!sentinel.exists());
            assert_eq!(fs::read(root.join(".git/HEAD")).unwrap(), before);
            fs::remove_dir(authority).unwrap();
        }
    }
}

#[test]
fn plugin_status_matches_bun_for_a_coherent_local_mirror_without_release_authority() {
    let temporary = tempfile::tempdir().unwrap();
    let fixture = temporary.path().canonicalize().unwrap();
    let repo = fixture.join("repo");
    let bin = fixture.join("bin");
    let home = fixture.join("home");
    for folder in [&repo, &bin, &home] {
        fs::create_dir(folder).unwrap();
    }
    std::os::unix::fs::symlink("/usr/bin/git", bin.join("git")).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .current_dir(&repo)
            .env("HOME", &home)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/hoklims/semctx.git",
    ]);
    let manifest = "apps/cli/package.json";
    let codex = "plugins/semctx-control/.codex-plugin/plugin.json";
    let claude = "plugins/claude-code/.claude-plugin/plugin.json";
    let write = |path: &str, bytes: &[u8]| {
        let destination = repo.join(path);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(destination, bytes).unwrap();
    };
    write(manifest, br#"{"version":"0.4.4"}"#);
    write(codex, br#"{"name":"semctx-control","version":"0.4.4"}"#);
    write(claude, br#"{"version":"0.4.4"}"#);
    for host in ["semctx-control", "claude-code"] {
        for name in [
            "semctx-index-worker.js",
            "semctx-mcp.js",
            "semctx-shared.js",
            "semctx.js",
        ] {
            write(&format!("plugins/{host}/dist/{name}"), name.as_bytes());
        }
    }
    git(&["add", "-f", "--", "apps", "plugins"]);
    git(&["commit", "-qm", "local mirror"]);
    git(&["update-ref", "refs/remotes/origin/stable", "HEAD"]);
    let entry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
    let bun = Command::new("bun")
        .args(["-p", "process.execPath"])
        .output()
        .unwrap();
    assert!(bun.status.success());
    let bun = String::from_utf8(bun.stdout).unwrap();
    let run = |cmd: &mut Command, args: &[&str]| {
        cmd.current_dir(&repo)
            .env("HOME", &home)
            .env("BUN_RUNTIME_TRANSPILER_CACHE_PATH", "0")
            .env("NO_COLOR", "1")
            .env("PATH", &bin)
            .arg("plugin-status")
            .args(args)
            .output()
            .unwrap()
    };
    let state = || {
        [
            ".git/config",
            ".git/index",
            ".git/HEAD",
            ".git/refs/remotes/origin/stable",
            manifest,
            codex,
            claude,
        ]
        .map(|file| fs::read(repo.join(file)).unwrap())
    };
    let compare = |args: &[&str]| {
        let before = state();
        let wanted = run(Command::new(bun.trim()).arg(&entry), args);
        let got = run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), args);
        assert_eq!(wanted.status.code(), Some(3), "{wanted:?}");
        assert_eq!(got.status.code(), Some(3), "{got:?}");
        assert_eq!(got.stdout, wanted.stdout, "{args:?}");
        assert_eq!(got.stderr, wanted.stderr, "{args:?}");
        assert_eq!(state(), before);
        got.stdout
    };
    let report: serde_json::Value = serde_json::from_slice(&compare(&["--json"])).unwrap();
    assert_eq!(report["publicRelease"]["authority"], "local-mirror");
    assert_eq!(report["publicRelease"]["status"], "unknown");
    assert_eq!(report["repository"]["matchesPublicRelease"], true);
    assert_eq!(report["repository"]["conveysDelivery"], false);
    assert_eq!(report["delivery"], "UNKNOWN");
    git(&["commit", "--allow-empty", "-qm", "unreleased head"]);
    let report: serde_json::Value =
        serde_json::from_slice(&compare(&["--host=all", "--json"])).unwrap();
    assert_eq!(report["repository"]["matchesPublicRelease"], false);
    compare(&["--host=all"]);

    let git_executable = bin.join("git");
    fs::remove_file(&git_executable).unwrap();
    fs::write(
        &git_executable,
        "#!/bin/sh\ncase \" $* \" in *' cat-file '*) /usr/bin/git update-ref refs/remotes/origin/stable HEAD;; esac\nexec /usr/bin/git \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&git_executable, fs::Permissions::from_mode(0o755)).unwrap();
    let prior = fs::read(repo.join(".git/refs/remotes/origin/stable")).unwrap();
    let drifted = run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), &["--json"]);
    assert_eq!(drifted.status.code(), Some(2));
    assert!(drifted.stdout.is_empty());
    assert_ne!(
        fs::read(repo.join(".git/refs/remotes/origin/stable")).unwrap(),
        prior
    );
    fs::remove_file(&git_executable).unwrap();
    std::os::unix::fs::symlink("/usr/bin/git", &git_executable).unwrap();

    write(
        codex,
        br#"{"name":"semctx-control","version":"0.4.3","\u0076ersion":"0.4.4"}"#,
    );
    git(&["add", "-f", "--", codex]);
    git(&["commit", "-qm", "ambiguous manifest"]);
    git(&["update-ref", "refs/remotes/origin/stable", "HEAD"]);
    let before = state();
    let reference = run(Command::new(bun.trim()).arg(&entry), &["--json"]);
    assert_eq!(reference.status.code(), Some(3));
    let report: serde_json::Value = serde_json::from_slice(&reference.stdout).unwrap();
    assert_eq!(report["publicRelease"]["authority"], "absent");
    assert_eq!(
        report["publicRelease"]["reasons"][0],
        "PUBLIC_RELEASE_MANIFEST_UNREADABLE"
    );
    let refused = run(&mut Command::new(env!("CARGO_BIN_EXE_semctx")), &["--json"]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(refused.stdout.is_empty());
    assert_eq!(state(), before);
}
