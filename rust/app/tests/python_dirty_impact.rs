#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const CONFIG: &str = r#"{"version":2,"selectionMode":"globs-v1","languages":{"python":"on"},"include":["**/*.py"],"exclude":[],"docsDirs":[],"migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[]}"#;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Retained {
    files: Vec<Vec<u8>>,
    entries: BTreeMap<String, ()>,
}

#[test]
fn verified_python_replacement_impact_works_without_effects_or_bun() {
    let temporary = tempfile::tempdir().unwrap();
    let scratch = temporary.path().canonicalize().unwrap();
    let root = scratch.join("fixture");
    let git_dir = scratch.join("git-bin");
    let workspace = root.join(".semctx");
    let python = root.join("service.py");
    let ignore = root.join(".gitignore");
    let state = workspace.join("verification-state.json");
    let db = workspace.join("semctx.db");
    let output_path = scratch.join("impact.json");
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
    fs::write(&ignore, ".semctx/\n").unwrap();
    let original = "def service(value):\n    return value\n";
    let replacement = original.replace("return value", "return value + 1");
    fs::write(&python, original).unwrap();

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
    let git = |args: &[&str]| {
        let out = run(&git_dir.join("git"), args);
        assert!(out.status.success(), "{args:?} {out:?}");
    };
    let native = |args: &[&str]| run(Path::new(env!("CARGO_BIN_EXE_semctx")), args);
    let retained = || -> Retained {
        let files = [&db, &state, &python, &ignore, &root.join(".git/index")]
            .iter()
            .map(|p| fs::read(p).unwrap())
            .collect();
        let entries = fs::read_dir(&workspace)
            .unwrap()
            .map(|e| (e.unwrap().file_name().to_string_lossy().into_owned(), ()))
            .collect();
        Retained { files, entries }
    };

    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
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
    let init_rec = native(&["index", "--record", "--json"]);
    assert!(init_rec.status.success(), "{init_rec:?}");

    fs::write(&python, &replacement).unwrap();
    let stale = retained();
    let stale_refusal = native(&["impact", "diff", "--json"]);
    assert_eq!(stale_refusal.status.code(), Some(2), "{stale_refusal:?}");
    assert_eq!(retained(), stale);

    let dirty_rec = native(&["index", "--record", "--json"]);
    assert!(dirty_rec.status.success(), "{dirty_rec:?}");
    let status = native(&["status", "--json"]);
    assert!(status.status.success(), "{status:?}");
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status_json["verdict"], "DIRTY_KNOWN");

    let bound = retained();
    let impact_json = native(&["impact", "diff", "--json"]);
    assert!(impact_json.status.success(), "{impact_json:?}");
    assert!(impact_json.stderr.is_empty(), "{impact_json:?}");
    let report: Value = serde_json::from_slice(&impact_json.stdout).unwrap();
    assert_eq!(
        report["changes"],
        json!({
            "files": [{ "path": "service.py", "status": "modified", "hunks": 1, "coverage": { "status": "analyzed", "language": "python" } }],
            "units": [{
                "id": "sym:function:service.py:service", "kind": "symbol", "file": "service.py", "side": "new",
                "lines": [{ "start": 2, "end": 2 }], "names": ["service"], "declarationKind": "function", "exported": null, "behavioral": true,
            }],
        })
    );
    assert_eq!(report["explicitlyUnaffected"], json!([]));
    assert!(report.to_string().contains("REVERSE_REACH_NOT_MODELED"));

    for flags in [
        &[][..],
        &["--json"],
        &["--format", "text"],
        &["--format", "json"],
    ] {
        let mut args = vec!["impact", "diff"];
        args.extend_from_slice(flags);
        let out = native(&args);
        assert!(out.status.success(), "{args:?} {out:?}");
        assert!(out.stderr.is_empty(), "{args:?} {out:?}");
        assert_eq!(retained(), bound);
    }

    for args in [
        &["impact", "diff", "--output", output_path.to_str().unwrap()][..],
        &["impact", "diff", "--base", "HEAD", "--json"],
        &["impact", "diff", "--staged", "--json"],
    ] {
        let refused = native(args);
        assert_eq!(refused.status.code(), Some(2), "{args:?} {refused:?}");
        assert_eq!(retained(), bound);
    }
    assert!(!output_path.exists());

    fs::write(&python, original.replace("value):", "value=0):")).unwrap();
    let sig_rec = native(&["index", "--record", "--json"]);
    assert!(sig_rec.status.success(), "{sig_rec:?}");
    let unsupported = retained();
    let refused = native(&["impact", "diff", "--json"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(retained(), unsupported);
}
