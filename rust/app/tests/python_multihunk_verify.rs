#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const CONFIG: &str = r#"{"version":2,"selectionMode":"globs-v1","languages":{"python":"on"},"include":["**/*.py"],"exclude":[],"docsDirs":[],"migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[]}"#;

fn check_multihunk(staged: bool) {
    let temporary = tempfile::tempdir().unwrap();
    let scratch = temporary.path().canonicalize().unwrap();
    let root = scratch.join("fixture");
    let git_dir = scratch.join("bin");
    let workspace = root.join(".semctx");
    let python = root.join("service.py");
    let ignore = root.join(".gitignore");
    let state = workspace.join("verification-state.json");
    let db = workspace.join("semctx.db");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir(&git_dir).unwrap();
    let git_binary = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("git"))
        .find(|p| p.is_file())
        .unwrap();
    std::os::unix::fs::symlink(git_binary.canonicalize().unwrap(), git_dir.join("git")).unwrap();
    let git_config = scratch.join("gitconfig");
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
            .env("NO_COLOR", "1")
            .env("PATH", &git_dir)
            .args(args)
            .output()
            .unwrap()
    };
    let git = |args: &[&str]| -> String {
        let out = run(&git_dir.join("git"), args);
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let native = |args: &[&str]| run(Path::new(env!("CARGO_BIN_EXE_semctx")), args);
    let retained = || -> [Vec<u8>; 5] {
        [
            fs::read(&state).unwrap(),
            fs::read(&db).unwrap(),
            fs::read(root.join(".git/index")).unwrap(),
            fs::read(&python).unwrap(),
            fs::read(&ignore).unwrap(),
        ]
    };

    let original = format!(
        "def north(value):\n    return value\n{}def middle(value):\n    return value * 7\n{}def south(value):\n    return value\n",
        "\n".repeat(9),
        "\n".repeat(9)
    );
    let ordinary_replacement = original.replace("return value\n", "return value + 1\n");
    let replacement = if staged {
        ordinary_replacement.replacen(
            "    return value + 1\n",
            "    adjusted = value + 1\n    result = adjusted\n    return result\n",
            1,
        )
    } else {
        ordinary_replacement
    };

    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    fs::write(&ignore, ".semctx/\n# Initial config\n").unwrap();
    fs::write(&python, original.replace("* 7", "* 6")).unwrap();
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
    fs::write(&python, &original).unwrap();
    git(&["add", ".gitignore", "service.py"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "update service",
    ]);
    let clean_rec = native(&["index", "--record", "--json"]);
    assert!(clean_rec.status.success(), "{clean_rec:?}");

    fs::write(&python, &replacement).unwrap();
    if staged {
        git(&["add", "service.py"]);
    }
    let patch = git(&["diff", "HEAD", "--unified=0"]);
    assert_eq!(patch.lines().filter(|l| l.starts_with("@@ ")).count(), 2);
    let dirty_rec = native(&["index", "--record", "--json"]);
    assert!(dirty_rec.status.success(), "{dirty_rec:?}");
    let status = native(&["status", "--json"]);
    assert!(status.status.success(), "{status:?}");
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status_json["verdict"], "DIRTY_KNOWN");

    let known = retained();
    let v_out = native(&["verify", "diff", "--json"]);
    assert!(v_out.status.success(), "{v_out:?}");
    let report: Value = serde_json::from_slice(&v_out.stdout).unwrap();
    assert_eq!(report["changedFiles"], json!(["service.py"]));
    let north = json!({ "id": "sym:function:service.py:north", "name": "north", "kind": "function", "file": "service.py" });
    let south = json!({ "id": "sym:function:service.py:south", "name": "south", "kind": "function", "file": "service.py" });
    assert_eq!(
        report["changedSymbols"],
        if staged {
            json!([north])
        } else {
            json!([north, south])
        }
    );
    assert_eq!(
        report["coChangedFiles"],
        json!([{ "file": "service.py", "coChanged": [{ "file": ".gitignore", "commits": 2 }] }])
    );

    for flags in [
        &[][..],
        &["--json"],
        &["--strict", "--json"],
        &["--format", "github"],
    ] {
        let mut args = vec!["verify", "diff"];
        if staged {
            args.push("--staged");
        }
        args.extend_from_slice(flags);
        let out = native(&args);
        let code = if flags.contains(&"--strict") { 3 } else { 0 };
        assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
        assert_eq!(retained(), known);
    }

    let previous_state: Value = serde_json::from_slice(&known[0]).unwrap();
    let prior_ts = previous_state["recordedAt"].as_str().unwrap().to_owned();
    let previous_masked = String::from_utf8(known[0].clone())
        .unwrap()
        .replace(&prior_ts, "<clock>");

    for flags in [
        &[][..],
        &["--json"],
        &["--strict", "--json"],
        &["--format", "github"],
    ] {
        std::thread::sleep(std::time::Duration::from_millis(2));
        let mut args = vec!["verify", "diff", "--record"];
        args.extend_from_slice(flags);
        let out = native(&args);
        let code = if flags.contains(&"--strict") { 3 } else { 0 };
        assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
        let current = retained();
        assert_eq!(current[1..], known[1..]);
        let next_raw = String::from_utf8(current[0].clone()).unwrap();
        let next_state: Value = serde_json::from_str(&next_raw).unwrap();
        let stamp = next_state["recordedAt"].as_str().unwrap().to_owned();
        assert_ne!(stamp, prior_ts);
        assert_eq!(next_state["verdict"], "WARN");
        assert_eq!(next_raw.replace(&stamp, "<clock>"), previous_masked);
        fs::write(&state, &known[0]).unwrap();
    }

    let repeat_rec = native(&["index", "--record", "--json"]);
    assert!(!repeat_rec.status.success());
    assert_eq!(retained(), known);

    fs::write(
        &state,
        known[0].iter().copied().collect::<Vec<_>>().trim_ascii(),
    )
    .unwrap();
    let reformatted = retained();
    let ref_rec = native(&["verify", "diff", "--record", "--json"]);
    assert!(!ref_rec.status.success());
    assert_eq!(retained(), reformatted);
    fs::write(&state, &known[0]).unwrap();

    fs::write(
        &python,
        replacement.replace("return value + 1", "return value + 2"),
    )
    .unwrap();
    let stale = retained();
    assert!(
        !native(&["verify", "diff", "--record", "--json"])
            .status
            .success()
    );
    assert_eq!(retained(), stale);
    fs::write(&python, &replacement).unwrap();
    if staged {
        let refused = native(&["verify", "diff", "--staged", "--record", "--json"]);
        assert_eq!(refused.status.code(), Some(1));
        assert_eq!(retained(), known);
    }

    fs::write(
        &python,
        replacement.replace(
            "def middle",
            "def extra(value):\n    return value\n\ndef middle",
        ),
    )
    .unwrap();
    if staged {
        git(&["add", "service.py"]);
    }
    let mixed_patch = git(&["diff", "HEAD", "--unified=0"]);
    assert_eq!(
        mixed_patch.lines().filter(|l| l.starts_with("@@ ")).count(),
        3
    );
    let mix_rec = native(&["index", "--record", "--json"]);
    assert!(mix_rec.status.success(), "{mix_rec:?}");
    let unsupported = retained();
    assert_eq!(native(&["verify", "diff", "--json"]).status.code(), Some(2));
    assert!(
        !native(&["verify", "diff", "--record", "--json"])
            .status
            .success()
    );
    assert_eq!(retained(), unsupported);
}

#[test]
fn verified_python_replacement_hunks_repeat_only_the_timestamp_without_bun() {
    check_multihunk(false);
    check_multihunk(true);
}
