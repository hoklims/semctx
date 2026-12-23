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

fn check(mode: &str) {
    let temporary = tempfile::tempdir().unwrap();
    let scratch = temporary.path().canonicalize().unwrap();
    let root = scratch.join("fixture");
    let git_dir = scratch.join("bin");
    let workspace = root.join(".semctx");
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

    let files = [
        (
            "helpers.py",
            "def helper(value):\n    return value * 7\n",
            "def helper(value):\n    return value * 8\n",
        ),
        (
            "service.py",
            "def service(value):\n    return value\n",
            "def service(value):\n    return value + 1\n",
        ),
    ];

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
            fs::read(workspace.join("semctx.db")).unwrap(),
            fs::read(workspace.join("verification-state.json")).unwrap(),
            fs::read(root.join(".git/index")).unwrap(),
            fs::read(root.join(files[0].0)).unwrap(),
            fs::read(root.join(files[1].0)).unwrap(),
        ]
    };

    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    for (path, original, _) in files {
        fs::write(root.join(path), original).unwrap();
    }
    git(&["add", "-f", ".gitignore", "helpers.py", "service.py"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "initial",
    ]);
    let clean_rec = native(&["index", "--record", "--json"]);
    assert!(clean_rec.status.success(), "{clean_rec:?}");

    for (path, _, replacement) in files {
        fs::write(root.join(path), replacement).unwrap();
    }
    if mode == "staged" {
        git(&["add", "helpers.py", "service.py"]);
    }
    if mode == "mixed" {
        git(&["add", "service.py"]);
    }
    let clean_incumbent = retained();
    let plain_refusals: Vec<&[&str]> = if mode == "mixed" {
        vec![&["index"], &["index", "--record", "--json"]]
    } else {
        vec![&["index"]]
    };
    for args in plain_refusals {
        assert!(!native(args).status.success(), "{args:?}");
        assert_eq!(retained(), clean_incumbent);
    }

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
    assert_eq!(report["changedFiles"], json!(["helpers.py", "service.py"]));
    assert_eq!(
        report["changedSymbols"],
        json!([
            { "id": "sym:function:helpers.py:helper", "name": "helper", "kind": "function", "file": "helpers.py" },
            { "id": "sym:function:service.py:service", "name": "service", "kind": "function", "file": "service.py" },
        ])
    );

    let source: &[&str] = if mode == "unstaged" {
        &[]
    } else {
        &["--staged"]
    };
    let sources: Vec<&[&str]> = if mode == "mixed" {
        vec![&[], source]
    } else {
        vec![source]
    };
    if mode == "mixed" {
        let staged_out = native(&["verify", "diff", "--staged", "--json"]);
        assert!(staged_out.status.success(), "{staged_out:?}");
        let staged_report: Value = serde_json::from_slice(&staged_out.stdout).unwrap();
        assert_eq!(staged_report["changedFiles"], json!(["service.py"]));
        assert_eq!(
            staged_report["changedSymbols"],
            json!([
                { "id": "sym:function:service.py:service", "name": "service", "kind": "function", "file": "service.py" },
            ])
        );
    }

    for source_flags in &sources {
        for flags in [
            &[][..],
            &["--json"],
            &["--strict", "--json"],
            &["--format", "github"],
        ] {
            let mut args = vec!["verify", "diff"];
            args.extend_from_slice(source_flags);
            args.extend_from_slice(flags);
            let out = native(&args);
            let code = if flags.contains(&"--strict") { 3 } else { 0 };
            assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
            assert_eq!(retained(), known);
        }
    }

    let mut unsupported_cmds: Vec<&[&str]> = vec![&["index", "--record", "--json"], &["index"]];
    if mode == "mixed" {
        unsupported_cmds.extend([
            &["verify", "diff", "--record", "--json"][..],
            &["status", "--json"],
            &["index-health"],
        ]);
    }
    for args in unsupported_cmds {
        assert!(!native(args).status.success(), "{args:?}");
        assert_eq!(retained(), known);
    }
    if mode != "unstaged" {
        let refused = native(&["verify", "diff", "--staged", "--record", "--json"]);
        assert_eq!(refused.status.code(), Some(1));
        assert_eq!(retained(), known);
    }

    let (path, original, replacement) = files[0];
    fs::write(root.join(path), replacement.replace("* 8", "* 9")).unwrap();
    let stale = retained();
    let mut stale_args = vec!["verify", "diff"];
    stale_args.extend_from_slice(source);
    stale_args.push("--json");
    assert_eq!(native(&stale_args).status.code(), Some(2));
    assert_eq!(retained(), stale);

    fs::write(
        root.join(path),
        format!("{original}\n\ndef extra(value):\n    return value\n"),
    )
    .unwrap();
    if mode == "staged" {
        git(&["add", "helpers.py", "service.py"]);
    }
    let add_patch = git(&["diff", "HEAD", "--unified=0"]);
    assert!(
        add_patch
            .lines()
            .any(|l| l.starts_with("@@ ") && l.contains(",0 +"))
    );
    assert!(native(&["index", "--record", "--json"]).status.success());
    let unsupported = retained();
    assert_eq!(native(&stale_args).status.code(), Some(2));
    assert_eq!(retained(), unsupported);

    if mode == "mixed" {
        fs::write(root.join(path), replacement).unwrap();
        let (staged_path, _, staged_replacement) = files[1];
        fs::write(
            root.join(staged_path),
            staged_replacement.replace("+ 1", "+ 2"),
        )
        .unwrap();
        assert!(
            git(&["status", "--short"])
                .lines()
                .any(|l| l == "MM service.py")
        );
        assert!(native(&["index", "--record", "--json"]).status.success());
        let overlapping = retained();
        for source_flags in &sources {
            let mut args = vec!["verify", "diff"];
            args.extend_from_slice(source_flags);
            args.push("--json");
            assert_eq!(native(&args).status.code(), Some(2));
            assert_eq!(retained(), overlapping);
        }
    }
}

#[test]
fn verified_python_replacements_across_two_files_work_without_recording_or_bun() {
    for mode in ["unstaged", "staged"] {
        check(mode);
    }
}

#[test]
fn mixed_python_staged_report_uses_only_the_staged_replacement_without_bun() {
    check("mixed");
}
