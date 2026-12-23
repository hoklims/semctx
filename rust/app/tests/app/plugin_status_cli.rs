#![cfg(all(unix, feature = "native-only"))]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
fn plugin_status_handles_absent_hosts_without_writing_delivery_state() {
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
    let state = || {
        (
            fs::read(root.join(".git/config")).unwrap(),
            fs::read(root.join(".git/HEAD")).unwrap(),
            fs::read_dir(&root).unwrap().count(),
            fs::read_dir(temporary.path()).unwrap().count(),
        )
    };
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .env("PATH", &bin)
            .args(["plugin-status"])
            .args(args)
            .output()
            .unwrap()
    };
    let check = |args: &[&str], code: i32| {
        let before = state();
        let got = run(args);
        assert_eq!(got.status.code(), Some(code), "{args:?} {got:?}");
        assert_eq!(state(), before);
        if code == 1 {
            assert!(!got.stderr.is_empty(), "{args:?}");
        } else {
            assert!(got.stderr.is_empty(), "{args:?} {got:?}");
        }
        got.stdout
    };
    let report: serde_json::Value = serde_json::from_slice(&check(&["--json"], 3)).unwrap();
    assert_eq!(report["hosts"]["claude"]["requested"], false);
    assert_eq!(report["hosts"]["codex"]["detected"], false);
    assert_eq!(report["repository"]["conveysDelivery"], false);
    check(&["--host=all"], 3);
    check(&["--host=codex", "--json"], 3);
    check(&["--host=claude", "--json"], 3);
    check(&["--host"], 1);
    check(&["--host=other"], 1);

    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/hoklims/semctx.git",
    ]);
    let report: serde_json::Value =
        serde_json::from_slice(&check(&["--host=all", "--json"], 3)).unwrap();
    assert_eq!(
        report["publicRelease"]["reasons"][0],
        "PUBLIC_RELEASE_REF_ABSENT"
    );

    git(&["update-ref", "refs/remotes/origin/stable", "HEAD"]);
    let before = state();
    let mirror = run(&["--host=all", "--json"]);
    assert_eq!(mirror.status.code(), Some(2));
    assert!(mirror.stdout.is_empty());
    assert_eq!(state(), before);
    git(&["update-ref", "-d", "refs/remotes/origin/stable"]);

    let sentinel = root.join("unexpected-host-call");
    let host = bin.join("codex");
    fs::write(&host, "#!/bin/sh\n: > unexpected-host-call\n").unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    let before = state();
    let result = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(&root)
        .env("NO_COLOR", "1")
        .env("PATH", &bin)
        .env_remove("CODEX_HOME")
        .args(["plugin-status", "--host=codex", "--json"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    assert!(!sentinel.exists());
    assert_eq!(state(), before);
}

#[test]
fn plugin_status_handles_detected_claude_with_an_empty_explicit_profile() {
    let temporary = tempfile::tempdir().unwrap();
    let fixture = temporary.path().canonicalize().unwrap();
    let profile = fixture.join("profile");
    let home = fixture.join("home");
    let root = fixture.join("project");
    let bin = fixture.join("bin");
    for folder in [&profile, &home, &root, &bin] {
        fs::create_dir(folder).unwrap();
    }
    let git_executable = ["/usr/bin/git", "/bin/git"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .unwrap();
    std::os::unix::fs::symlink(git_executable, bin.join("git")).unwrap();
    let sentinel = root.join("unexpected-host-call");
    let host = bin.join("claude");
    fs::write(&host, "#!/bin/sh\n: > unexpected-host-call\n").unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .env("HOME", &home)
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
        let actual = run(args);
        assert_eq!(actual.status.code(), Some(3), "{args:?} {actual:?}");
        assert!(actual.stderr.is_empty(), "{args:?} {actual:?}");
        if args.contains(&"--json") {
            let report: serde_json::Value = serde_json::from_slice(&actual.stdout).unwrap();
            assert_eq!(report["hosts"]["claude"]["detected"], true);
            assert_eq!(report["hosts"]["claude"]["requested"], true);
        } else {
            assert!(!actual.stdout.is_empty());
        }
        assert_eq!(state(), before);
        assert!(!sentinel.exists());
    }
    fs::create_dir(profile.join("plugins")).unwrap();
    fs::write(profile.join("plugins/known_marketplaces.json"), "{}").unwrap();
    let before = state();
    let refuse = run(&["--host=claude", "--json"]);
    assert_eq!(refuse.status.code(), Some(2));
    assert!(refuse.stdout.is_empty());
    assert_eq!(state(), before);
    assert!(!sentinel.exists());

    fs::remove_dir_all(profile.join("plugins")).unwrap();
    let git = bin.join("git");
    fs::remove_file(&git).unwrap();
    fs::write(
        &git,
        format!(
            "#!/bin/sh\n/bin/mkdir -p \"$CLAUDE_CONFIG_DIR/plugins\"\nexec {git_executable} \"$@\"\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let during_read = run(&["--host=claude", "--json"]);
    assert!(profile.join("plugins").is_dir());
    assert_eq!(during_read.status.code(), Some(2));
    assert!(during_read.stdout.is_empty());
    assert!(!sentinel.exists());
}

#[test]
fn plugin_status_handles_detected_codex_at_the_observed_git_boundary() {
    let temporary = tempfile::tempdir().unwrap();
    let fixture = temporary.path().canonicalize().unwrap();
    let profile = fixture.join("profile");
    let home = fixture.join("home");
    let root = fixture.join("project");
    let bin = fixture.join("bin");
    for folder in [&profile, &home, &root, &bin] {
        fs::create_dir(folder).unwrap();
    }
    let git_executable = ["/usr/bin/git", "/bin/git"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .unwrap();
    std::os::unix::fs::symlink(git_executable, bin.join("git")).unwrap();
    let host = bin.join("codex");
    let sentinel = root.join("unexpected-host-call");
    fs::write(&host, "#!/bin/sh\n: > unexpected-host-call\n").unwrap();
    fs::set_permissions(&host, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&root)
            .env("HOME", &home)
            .env("CODEX_HOME", &profile)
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
        let actual = run(args);
        assert_eq!(actual.status.code(), Some(3), "{args:?} {actual:?}");
        assert!(actual.stderr.is_empty(), "{args:?} {actual:?}");
        if args.contains(&"--json") {
            let report: serde_json::Value = serde_json::from_slice(&actual.stdout).unwrap();
            assert_eq!(report["hosts"]["codex"]["detected"], true);
            assert!(report["hosts"]["codex"]["marketplace"]["configured"].is_null());
            assert_eq!(report["hosts"]["codex"]["reasons"][0], "HOST_QUERY_FAILED");
        } else {
            assert!(!actual.stdout.is_empty());
        }
        assert!(
            [&profile, &home, &root]
                .into_iter()
                .all(|p| fs::read_dir(p).unwrap().next().is_none())
        );
        assert!(!sentinel.exists());
    }
    let git = Command::new(git_executable)
        .current_dir(&fixture)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(git.status.success(), "{git:?}");
    let ancestor = run(&["--host=codex", "--json"]);
    assert_eq!(ancestor.status.code(), Some(2));
    assert!(ancestor.stdout.is_empty());
    assert!(!sentinel.exists());
    #[cfg(target_os = "linux")]
    {
        let initialized = Command::new(git_executable)
            .current_dir(&root)
            .args(["init", "-q"])
            .output()
            .unwrap();
        assert!(initialized.status.success(), "{initialized:?}");
        let before = fs::read(root.join(".git/HEAD")).unwrap();
        let args = ["--host=codex", "--json"];
        let actual = run(&args);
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
        assert_eq!(actual.status.code(), Some(3), "{actual:?}");
        assert!(actual.stderr.is_empty());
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
            let declined = run(&args);
            assert_eq!(declined.status.code(), Some(2));
            assert!(declined.stdout.is_empty());
            assert!(!sentinel.exists());
            assert_eq!(fs::read(root.join(".git/HEAD")).unwrap(), before);
            fs::remove_dir(authority).unwrap();
        }
    }
}

#[test]
fn plugin_status_handles_a_coherent_local_mirror_without_release_authority() {
    let temporary = tempfile::tempdir().unwrap();
    let fixture = temporary.path().canonicalize().unwrap();
    let repo = fixture.join("repo");
    let bin = fixture.join("bin");
    let home = fixture.join("home");
    for folder in [&repo, &bin, &home] {
        fs::create_dir(folder).unwrap();
    }
    let git_executable = ["/usr/bin/git", "/bin/git"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .unwrap();
    std::os::unix::fs::symlink(git_executable, bin.join("git")).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new(git_executable)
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
        for name in ["semctx-mcp.js", "semctx.js"] {
            write(&format!("plugins/{host}/dist/{name}"), name.as_bytes());
        }
    }
    git(&["add", "-f", "--", "apps", "plugins"]);
    git(&["commit", "-qm", "local mirror"]);
    git(&["update-ref", "refs/remotes/origin/stable", "HEAD"]);
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
            .current_dir(&repo)
            .env("HOME", &home)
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
    let check = |args: &[&str]| {
        let before = state();
        let got = run(args);
        assert_eq!(got.status.code(), Some(3), "{args:?} {got:?}");
        assert!(got.stderr.is_empty(), "{args:?} {got:?}");
        assert_eq!(state(), before);
        got.stdout
    };
    let report: serde_json::Value = serde_json::from_slice(&check(&["--json"])).unwrap();
    assert_eq!(report["publicRelease"]["authority"], "local-mirror");
    assert_eq!(report["publicRelease"]["status"], "unknown");
    assert_eq!(report["repository"]["matchesPublicRelease"], true);
    assert_eq!(report["repository"]["conveysDelivery"], false);
    assert_eq!(report["delivery"], "UNKNOWN");
    git(&["commit", "--allow-empty", "-qm", "unreleased head"]);
    let report: serde_json::Value =
        serde_json::from_slice(&check(&["--host=all", "--json"])).unwrap();
    assert_eq!(report["repository"]["matchesPublicRelease"], false);
    assert!(!check(&["--host=all"]).is_empty());

    let git_shim = bin.join("git");
    fs::remove_file(&git_shim).unwrap();
    fs::write(
        &git_shim,
        format!(
            "#!/bin/sh\ncase \" $* \" in *' cat-file '*) {git_executable} update-ref refs/remotes/origin/stable HEAD;; esac\nexec {git_executable} \"$@\"\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&git_shim, fs::Permissions::from_mode(0o755)).unwrap();
    let prior = fs::read(repo.join(".git/refs/remotes/origin/stable")).unwrap();
    let drifted = run(&["--json"]);
    assert_eq!(drifted.status.code(), Some(2));
    assert!(drifted.stdout.is_empty());
    assert_ne!(
        fs::read(repo.join(".git/refs/remotes/origin/stable")).unwrap(),
        prior
    );
    fs::remove_file(&git_shim).unwrap();
    std::os::unix::fs::symlink(git_executable, &git_shim).unwrap();

    write(
        codex,
        br#"{"name":"semctx-control","version":"0.4.3","\u0076ersion":"0.4.4"}"#,
    );
    git(&["add", "-f", "--", codex]);
    git(&["commit", "-qm", "ambiguous manifest"]);
    git(&["update-ref", "refs/remotes/origin/stable", "HEAD"]);
    let before = state();
    let refused = run(&["--json"]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(refused.stdout.is_empty());
    assert_eq!(state(), before);
}
