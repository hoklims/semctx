#![cfg(all(any(unix, windows), feature = "native-only"))]

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const VERSION: &str = env!("SEMCTX_CLI_VERSION");
const SOURCE: &str = "https://github.com/hoklims/semctx.git";
const OLD: &str = "0.4.5";

fn metadata(bin: &Path, name: &str, version: Option<&str>, source: &str) -> Vec<(String, String)> {
    let mut files = Vec::new();
    if name == "codex" {
        let registration = if version.is_some() {
            "[plugins.\"semctx-control@semctx-stable\"]\nenabled = true\n"
        } else {
            ""
        };
        files.push(("codex-home/config.toml".into(),format!("[marketplaces.semctx-stable]\nsource_type = \"git\"\nsource = \"{source}\"\nref = \"stable\"\n{registration}")));
        files.push(("codex-home/.tmp/marketplaces/semctx-stable/.codex-marketplace-install.json".into(),
          json!({"source_type":"git","source":source,"ref_name":"stable","sparse_paths":[],"revision":"a".repeat(40)}).to_string()));
        if let Some(version) = version {
            files.push((format!("codex-home/plugins/cache/semctx-stable/semctx-control/{version}/.codex-plugin/plugin.json"),json!({"name":"semctx-control","version":version}).to_string()));
        }
    } else {
        let path = "claude-home/plugins/marketplaces/semctx-stable";
        files.push(("claude-home/plugins/known_marketplaces.json".into(),
         json!({"semctx-stable":{"source":{"source":"github","repo":if source==SOURCE{"hoklims/semctx"}else{"different/repo"},"ref":"stable"},"installLocation":bin.join(path),"lastUpdated":"2026-01-01T00:00:00Z"}}).to_string()));
        files.push((
            format!("{path}/.claude-plugin/marketplace.json"),
            json!({"name":"semctx-stable"}).to_string(),
        ));
        if let Some(version) = version {
            let cache = format!("claude-home/plugins/cache/semctx-stable/semctx/{version}");
            files.push(("claude-home/plugins/installed_plugins.json".into(),json!({"version":2,"plugins":{"semctx@semctx-stable":[{"scope":"user","version":version,"installPath":bin.join(&cache)}]}}).to_string()));
            files.push((
                "claude-home/settings.json".into(),
                json!({"enabledPlugins":{"semctx@semctx-stable":true}}).to_string(),
            ));
            files.push((
                format!("{cache}/.claude-plugin/plugin.json"),
                json!({"name":"semctx","version":version}).to_string(),
            ));
        }
    }
    files
}

fn existing(bin: &Path, name: &str, version: &str, source: &str) {
    for (path, data) in metadata(bin, name, Some(version), source) {
        let file = bin.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }
}

// Emit exactly the files the fake host would have written, entirely under this test's
// private profile. The log lives outside the workspace.
fn writes(bin: &Path, stage: &str, files: Vec<(String, String)>) -> String {
    let mut commands = String::new();
    for (i, (path, data)) in files.into_iter().enumerate() {
        let src = format!("{stage}-{i}");
        fs::write(bin.join(&src), data).unwrap();
        let parent = Path::new(&path).parent().unwrap().to_str().unwrap();
        #[cfg(windows)]
        {
            let path = path.replace('/', "\\");
            let parent = parent.replace('/', "\\");
            commands.push_str(&format!("if not exist \"%~dp0{parent}\" mkdir \"%~dp0{parent}\"\r\ncopy /y \"%~dp0{src}\" \"%~dp0{path}\" >nul || exit /b 31\r\n"));
        }
        #[cfg(unix)]
        commands.push_str(&format!(
            "/bin/mkdir -p \"$HOME/{parent}\"\n/bin/cp \"$HOME/{src}\" \"$HOME/{path}\"\n"
        ));
    }
    commands
}

#[derive(Default, Clone, Copy)]
enum Probe {
    #[default]
    Empty,
    UnknownCommand,
    UnexpectedArgument,
    UnrecognizedList,
    Generic,
    Malformed,
    InvalidRow,
    ProfileChanged,
    WorkspaceChanged,
}

fn probe_commands(name: &str, probe: Probe) -> String {
    let (market, plugins) = if name == "codex" {
        (r#"{"marketplaces":[]}"#, r#"{"installed":[]}"#)
    } else {
        ("[]", "[]")
    };
    let (market, mcode) = match probe {
        Probe::UnknownCommand => ("error: unknown command 'plugin'", 1),
        Probe::UnexpectedArgument => ("error: unexpected argument 'marketplace' found", 2),
        _ => (market, 0),
    };
    let (plugins, pcode) = match probe {
        Probe::UnrecognizedList => ("error: unrecognized subcommand 'list'", 2),
        Probe::Generic => (
            "HOST_PRIVATE_DIAGNOSTIC error: unknown command 'plugin'",
            19,
        ),
        Probe::Malformed => ("{", 0),
        Probe::InvalidRow => (r#"{"installed":[{}]}"#, 0),
        _ => (plugins, 0),
    };
    #[cfg(windows)]
    {
        let change = match probe {
            Probe::ProfileChanged => {
                "mkdir \"%~dp0codex-home\"\r\necho [broken>\"%~dp0codex-home\\config.toml\"\r\n"
            }
            Probe::WorkspaceChanged => "echo conflict>\"%TEST_PROJECT%\\.semctx\"\r\n",
            _ => "",
        };
        format!(
            "if \"%USERPROFILE%\\\"==\"%~dp0\" goto ordinary\r\necho {name} %*>>\"%~dp0probes\"\r\necho private>\"%USERPROFILE%\\bookkeeping\"\r\necho HOST_PRIVATE_DIAGNOSTIC 1>&2\r\nif \"%2\"==\"marketplace\" goto probe_market\r\n{change}echo {plugins}\r\nexit /b {pcode}\r\n:probe_market\r\necho {market}\r\nexit /b {mcode}\r\n:ordinary\r\n"
        )
    }
    #[cfg(unix)]
    {
        let change = match probe {
            Probe::ProfileChanged => {
                "/bin/mkdir -p \"$fixture/codex-home\"\nprintf '[broken' > \"$fixture/codex-home/config.toml\"\n"
            }
            Probe::WorkspaceChanged => "printf 'conflict' > \"$TEST_PROJECT/.semctx\"\n",
            _ => "",
        };
        format!(
            "fixture=${{0%/*}}\nif [ \"$HOME\" != \"$fixture\" ]; then\nprintf '%s\\n' \"{name} $*\" >> \"$fixture/probes\"\necho private > \"$HOME/bookkeeping\"\necho HOST_PRIVATE_DIAGNOSTIC >&2\nif [ \"$2\" = marketplace ]; then printf '%s\\n' \"{market}\"; exit {mcode}; fi\n{change}printf '%s\\n' \"{plugins}\"\nexit {pcode}\nfi\n",
            market = market.replace('\"', "\\\""),
            plugins = plugins.replace('\"', "\\\"")
        )
    }
}

#[derive(Default)]
struct Fake {
    probe: Probe,
    failure: bool,
    keep_old: bool,
    disabled: bool,
    wrong_source: bool,
}

fn host(bin: &Path, name: &str, fake: Fake) {
    let probe = probe_commands(name, fake.probe);
    let reported = match (fake.keep_old, VERSION == OLD) {
        (true, false) => OLD,
        (true, true) => "0.4.4",
        _ => VERSION,
    };
    let inventory = if name == "codex" {
        json!({"installed":[{"pluginId":"semctx-control@semctx-stable","enabled":!fake.disabled,"installed":true,"version":reported}]})
    } else {
        json!([{"id":"semctx@semctx-stable","enabled":!fake.disabled,"scope":"user","version":reported}])
    };
    let source = if fake.wrong_source {
        "https://example.invalid/other.git"
    } else {
        SOURCE
    };
    let marketplace = writes(
        bin,
        &format!("{name}-market"),
        metadata(bin, name, None, source),
    );
    let plugin = writes(
        bin,
        &format!("{name}-plugin"),
        metadata(bin, name, Some(reported), SOURCE),
    );
    #[cfg(windows)]
    {
        let fail = if fake.failure {
            "echo HOST_PRIVATE_DIAGNOSTIC 1>&2\r\nexit /b 19\r\n"
        } else {
            ""
        };
        fs::write(bin.join(format!("{name}.cmd")),format!(
            "@echo off\r\n{probe}echo {name} %*>>\"%~dp0calls\"\r\n{fail}if \"%2\"==\"list\" goto list\r\nif \"%2\"==\"marketplace\" goto market\r\n{plugin}exit /b 0\r\n:market\r\nif \"%3\"==\"upgrade\" exit /b 0\r\nif \"%3\"==\"update\" exit /b 0\r\n{marketplace}exit /b 0\r\n:list\r\necho {inventory}\r\nexit /b 0\r\n"
        )).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = bin.join(name);
        let fail = if fake.failure {
            "echo HOST_PRIVATE_DIAGNOSTIC >&2\nexit 19\n"
        } else {
            ""
        };
        fs::write(&script,format!(
            "#!/bin/sh\nset -e\n{probe}printf '%s\\n' \"{name} $*\" >> \"$HOME/calls\"\n{fail}if [ \"$2\" = list ]; then printf '%s\\n' '{inventory}'; elif [ \"$2\" = marketplace ]; then\nif [ \"$3\" = upgrade ] || [ \"$3\" = update ]; then exit 0; fi\n{marketplace}else\n{plugin}fi\n"
        )).unwrap();
        fs::set_permissions(script, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn git_directory() -> PathBuf {
    let dir = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .find(|dir| {
            dir.join(format!("git{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        })
        .unwrap();
    for name in ["claude", "codex"] {
        for ext in ["", ".cmd", ".bat", ".exe"] {
            assert!(!dir.join(format!("{name}{ext}")).exists());
        }
    }
    dir
}

fn install(root: &Path, bin: &Path, selection: &str, code: i32) -> Value {
    let path = std::env::join_paths([bin, &git_directory()]).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .env("PATH", path)
        .env("PATHEXT", ".EXE;.CMD")
        .env("HOME", bin)
        .env("TEST_PROJECT", root)
        .env("USERPROFILE", bin)
        .env("CODEX_HOME", bin.join("codex-home"))
        .env("CLAUDE_CONFIG_DIR", bin.join("claude-home"))
        .args(["install", "--json", "--host", selection])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("HOST_PRIVATE_DIAGNOSTIC"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("HOST_PRIVATE_DIAGNOSTIC"));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn log(bin: &Path) -> Vec<String> {
    fs::read_to_string(bin.join("calls"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn fresh_hosts_use_stable_user_commands_and_do_not_initialize_outside_git() {
    let bin = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for name in ["claude", "codex"] {
        host(bin.path(), name, Fake::default());
    }
    let report = install(repo.path(), bin.path(), "all", 0);
    assert_eq!(probe_log(bin.path()), PROBES);
    assert_eq!(
        log(bin.path()),
        [
            "claude plugin marketplace add hoklims/semctx@stable --scope user",
            "claude plugin install semctx@semctx-stable --scope user",
            "claude plugin list --json",
            "codex plugin marketplace add hoklims/semctx --ref stable --json",
            "codex plugin add semctx-control@semctx-stable --json",
            "codex plugin list --json",
        ]
    );
    assert_eq!(report["hosts"]["claude"]["status"], "installed");
    assert_eq!(report["hosts"]["codex"]["status"], "installed");
    assert_eq!(report["setup"]["status"], "not-a-repository");
    assert_eq!(fs::read_dir(repo.path()).unwrap().count(), 0);
}

#[test]
fn registered_stable_hosts_upgrade_in_place_and_verify_the_installed_version() {
    let bin = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for name in ["claude", "codex"] {
        existing(bin.path(), name, OLD, SOURCE);
        host(bin.path(), name, Fake::default());
    }
    let report = install(repo.path(), bin.path(), "all", 0);
    assert_eq!(probe_log(bin.path()), PROBES);
    assert_eq!(
        log(bin.path()),
        [
            "claude plugin marketplace update semctx-stable",
            "claude plugin update semctx@semctx-stable --scope user",
            "claude plugin list --json",
            "codex plugin marketplace upgrade semctx-stable --json",
            "codex plugin add semctx-control@semctx-stable --json",
            "codex plugin list --json",
        ]
    );
    for name in ["claude", "codex"] {
        assert_eq!(report["hosts"][name]["status"], "updated");
    }
}

fn init_git(root: &Path) {
    assert!(
        Command::new(git_directory().join(format!("git{}", std::env::consts::EXE_SUFFIX)))
            .args(["init", "-q"])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("empty.gitconfig"))
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn host_failure_stops_before_writing_any_workspace_files_and_redacts_stderr() {
    let bin = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_git(repo.path());
    let ignore = repo.path().join(".gitignore");
    fs::write(&ignore, "keep\n").unwrap();
    host(
        bin.path(),
        "codex",
        Fake {
            failure: true,
            ..Fake::default()
        },
    );
    let report = install(repo.path(), bin.path(), "codex", 1);
    assert_eq!(report["steps"][0]["exitCode"], 19);
    assert_eq!(report["hosts"]["codex"]["status"], "failed");
    assert!(!repo.path().join(".semctx").exists());
    assert_eq!(fs::read_to_string(ignore).unwrap(), "keep\n");
    assert_eq!(report["setup"]["status"], "skipped");
    assert_eq!(log(bin.path()).len(), 1);
}

#[test]
fn successful_commands_cannot_certify_a_stale_or_disabled_plugin() {
    for name in ["codex", "claude"] {
        let bin = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        existing(bin.path(), name, OLD, SOURCE);
        host(
            bin.path(),
            name,
            Fake {
                keep_old: name == "codex",
                disabled: name == "claude",
                ..Fake::default()
            },
        );
        let report = install(repo.path(), bin.path(), name, 1);
        assert_eq!(report["hosts"][name]["status"], "failed");
        assert_eq!(report["setup"]["status"], "skipped");
        assert_eq!(log(bin.path()).len(), 3);
        assert_eq!(fs::read_dir(repo.path()).unwrap().count(), 0);
    }
}

#[test]
fn conflict_or_malformed_inventory_on_either_host_prevents_both_from_starting() {
    for name in ["codex", "claude"] {
        for broken in [false, true] {
            let bin = tempfile::tempdir().unwrap();
            let repo = tempfile::tempdir().unwrap();
            for host_name in ["claude", "codex"] {
                host(bin.path(), host_name, Fake::default());
            }
            existing(
                bin.path(),
                name,
                OLD,
                if broken {
                    SOURCE
                } else {
                    "https://example.invalid/unrelated.git"
                },
            );
            if broken {
                let path = if name == "codex" {
                    "codex-home/config.toml"
                } else {
                    "claude-home/plugins/installed_plugins.json"
                };
                fs::write(bin.path().join(path), "[malformed").unwrap();
            }
            let report = install(repo.path(), bin.path(), "all", 1);
            assert!(!bin.path().join("calls").exists());
            assert!(!bin.path().join("probes").exists());
            assert_eq!(
                report["hosts"][name]["status"],
                if broken { "failed" } else { "conflict" }
            );
            assert_eq!(fs::read_dir(repo.path()).unwrap().count(), 0);
        }
    }
}

#[test]
fn changed_source_after_add_never_reaches_plugin_install() {
    for name in ["codex", "claude"] {
        let bin = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        host(
            bin.path(),
            name,
            Fake {
                wrong_source: true,
                ..Fake::default()
            },
        );
        let report = install(repo.path(), bin.path(), name, 1);
        assert_eq!(report["setup"]["status"], "skipped");
        assert_eq!(log(bin.path()).len(), 1);
    }
}

#[test]
fn nested_workspace_conflict_at_git_root_blocks_all_host_commands() {
    let bin = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    init_git(repo.path());
    let nested = repo.path().join("subdirectory");
    fs::create_dir(&nested).unwrap();
    fs::write(repo.path().join(".semctx"), "keep").unwrap();
    for name in ["claude", "codex"] {
        host(bin.path(), name, Fake::default());
    }
    let report = install(&nested, bin.path(), "all", 1);
    // Both the Unix conflict preflight and the general installer return
    // the public workspace result before either host can be invoked.
    assert_eq!(report["ok"], false);
    assert_eq!(report["workspace"]["status"], "failed", "{report}");
    for host in ["claude", "codex"] {
        assert_eq!(report["hosts"][host]["steps"], json!([]));
    }
    assert!(!bin.path().join("calls").exists());
    assert_eq!(
        fs::read_to_string(repo.path().join(".semctx")).unwrap(),
        "keep"
    );
    assert_eq!(fs::read_dir(nested).unwrap().count(), 0);
    assert!(!bin.path().join("probes").exists());
}

#[test]
fn existing_authored_workspace_is_checked_before_the_upgrade_and_never_overwritten() {
    let bin = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    init_git(root);
    let semantic = root.join(".semctx/semantic");
    fs::create_dir_all(&semantic).unwrap();
    let config = root.join(".semctx/config.json");
    let source = include_str!("../../../packages/core/src/config-defaults-v1.json");
    fs::write(&config, source).unwrap();
    let authored = semantic.join("goals.sem");
    let contents = "goal goal.upgrade\n  statement: Keep my old project\n";
    fs::write(&authored, contents).unwrap();
    existing(bin.path(), "codex", OLD, SOURCE);
    host(
        bin.path(),
        "codex",
        Fake {
            failure: true,
            ..Fake::default()
        },
    );
    let report = install(root, bin.path(), "codex", 1);
    // The failed upgrade must never start workspace writes.
    assert_eq!(report["steps"][0]["exitCode"], 19, "{report}");
    assert_eq!(report["workspace"]["status"], "skipped");
    assert_eq!(
        log(bin.path()),
        ["codex plugin marketplace upgrade semctx-stable --json"]
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), source);
    assert_eq!(fs::read_to_string(&authored).unwrap(), contents);
    assert!(!root.join(".semctx/semctx.db").exists());

    fs::create_dir(semantic.join("invariants.sem")).unwrap();
    let refused = install(root, bin.path(), "codex", 1);
    assert_eq!(refused["workspace"]["status"], "failed");
    assert_eq!(log(bin.path()).len(), 1);
}

fn probe_log(bin: &Path) -> Vec<String> {
    fs::read_to_string(bin.join("probes"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

const PROBES: [&str; 4] = [
    "claude plugin marketplace list --json",
    "claude plugin list --json",
    "codex plugin marketplace list --json",
    "codex plugin list --json",
];

#[test]
fn incompatible_inventory_on_either_host_stops_both_before_mutation() {
    for (name, other, rejection) in [
        ("claude", "codex", Probe::UnknownCommand),
        ("codex", "claude", Probe::UnexpectedArgument),
        ("codex", "claude", Probe::UnrecognizedList),
    ] {
        let bin = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        host(bin.path(), other, Fake::default());
        host(
            bin.path(),
            name,
            Fake {
                probe: rejection,
                ..Fake::default()
            },
        );
        let report = install(repo.path(), bin.path(), "all", 1);
        assert_eq!(
            report["hosts"][name]["reason"],
            "HOST_INTERFACE_UNSUPPORTED"
        );
        assert_eq!(report["hosts"][name]["interfaceUnsupported"], true);
        assert_eq!(report["hosts"][other]["status"], "planned");
        assert_eq!(report["hosts"][other]["interfaceUnsupported"], false);
        assert!(
            report["next"][0]
                .as_str()
                .unwrap()
                .contains("does not support the plugin commands")
        );
        assert_eq!(probe_log(bin.path()), PROBES);
        assert!(!bin.path().join("calls").exists());
        assert!(!bin.path().join("bookkeeping").exists());
        assert_eq!(fs::read_dir(repo.path()).unwrap().count(), 0);
    }
}

#[test]
fn query_failures_and_invalid_inventories_do_not_claim_an_unsupported_interface() {
    for (probe, reason, exit_code) in [
        (Probe::Generic, "HOST_QUERY_FAILED", 19),
        (Probe::Malformed, "HOST_OUTPUT_MALFORMED", 0),
        (Probe::InvalidRow, "HOST_OUTPUT_MALFORMED", 0),
    ] {
        let bin = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        host(
            bin.path(),
            "codex",
            Fake {
                probe,
                ..Fake::default()
            },
        );
        let report = install(repo.path(), bin.path(), "codex", 1);
        let host = &report["hosts"]["codex"];
        assert_eq!(host["interfaceUnsupported"], false);
        assert_eq!(host["reason"], reason);
        assert_eq!(host["inventoryProbes"][1]["exitCode"], exit_code);
        assert!(!report["next"].to_string().contains("does not support"));
        assert!(!bin.path().join("calls").exists());
        assert_eq!(probe_log(bin.path()), &PROBES[2..]);
    }
}

#[test]
fn missing_requested_host_never_starts_its_peer() {
    let bin = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    host(bin.path(), "claude", Fake::default());
    let report = install(repo.path(), bin.path(), "all", 1);
    assert_eq!(report["hosts"]["codex"]["status"], "missing");
    assert_eq!(report["hosts"]["codex"]["reason"], "HOST_NOT_DETECTED");
    assert_eq!(report["hosts"]["claude"]["status"], "planned");
    assert!(!bin.path().join("calls").exists());
    assert!(!bin.path().join("probes").exists());
}

#[test]
fn changes_during_interface_checks_block_both_hosts() {
    for probe in [Probe::ProfileChanged, Probe::WorkspaceChanged] {
        let bin = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        init_git(repo.path());
        host(bin.path(), "claude", Fake::default());
        host(
            bin.path(),
            "codex",
            Fake {
                probe,
                ..Fake::default()
            },
        );
        let report = install(repo.path(), bin.path(), "all", 1);
        assert_eq!(probe_log(bin.path()), PROBES);
        assert!(!bin.path().join("calls").exists());
        assert_eq!(report["ok"], false);
        assert!(!repo.path().join(".gitignore").exists());
    }
}
