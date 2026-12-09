#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const CONFIG: &str = r#"{"version":2,"selectionMode":"globs-v1","languages":{"python":"on"},"include":["**/*.py"],"exclude":[],"docsDirs":[],"migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[]}"#;

fn indexer_bin_dir() -> &'static Path {
    static PAYLOAD: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    PAYLOAD
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .unwrap();
            let built = Command::new("bun")
                .current_dir(&repo_root)
                .arg(repo_root.join("scripts/build-typescript-indexer.ts"))
                .arg(dir.path())
                .output()
                .unwrap();
            assert!(
                built.status.success(),
                "build-typescript-indexer.ts failed: {}",
                String::from_utf8_lossy(&built.stderr)
            );
            fs::copy(env!("CARGO_BIN_EXE_semctx"), dir.path().join("semctx")).unwrap();
            dir
        })
        .path()
}

fn is_iso_millis(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 24
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'T'
        && b[11..13].iter().all(u8::is_ascii_digit)
        && b[13] == b':'
        && b[14..16].iter().all(u8::is_ascii_digit)
        && b[16] == b':'
        && b[17..19].iter().all(u8::is_ascii_digit)
        && b[19] == b'.'
        && b[20..23].iter().all(u8::is_ascii_digit)
        && b[23] == b'Z'
}

fn read_table_ids(db: &Connection, table: &str) -> Vec<Vec<String>> {
    let mut stmt = db
        .prepare(&format!("SELECT * FROM {table} ORDER BY id"))
        .unwrap();
    let cols = stmt.column_count();
    stmt.query_map([], |row| {
        let mut out = Vec::with_capacity(cols);
        for i in 0..cols {
            let rendered = match row.get_ref(i)? {
                ValueRef::Null => "null".to_owned(),
                ValueRef::Integer(v) => format!("i:{v}"),
                ValueRef::Real(v) => format!("r:{v}"),
                ValueRef::Text(v) => format!("t:{}", String::from_utf8_lossy(v)),
                ValueRef::Blob(v) => format!("b:{}", v.len()),
            };
            out.push(rendered);
        }
        Ok(out)
    })
    .unwrap()
    .map(|r| r.unwrap())
    .collect()
}

fn inspect_db(database: &Path) -> (Vec<Vec<String>>, Vec<Vec<String>>, Value, Value) {
    let db = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let integrity: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let task_frames = read_table_ids(&db, "task_frames");
    let context_packs = read_table_ids(&db, "context_packs");
    let control_str: String = db
        .query_row(
            "SELECT value FROM meta WHERE key = 'control_index_snapshot_v1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let plane_str: String = db
        .query_row(
            "SELECT value FROM meta WHERE key = 'plane_a_index_snapshot_v1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    (
        task_frames,
        context_packs,
        serde_json::from_str(&control_str).unwrap(),
        serde_json::from_str(&plane_str).unwrap(),
    )
}

fn check_recovery(staged: bool, two_files: bool) {
    let temporary = tempfile::tempdir().unwrap();
    let scratch = temporary.path().canonicalize().unwrap();
    let root = scratch.join("fixture");
    let git_dir = scratch.join("git-bin");
    let workspace = root.join(".semctx");
    let source = root.join("service.py");
    let helper_path = root.join("helpers.py");
    let database = workspace.join("semctx.db");
    let state = workspace.join("verification-state.json");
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
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    let original = "def service(value):\n    return value\n";
    let replacement = original.replace("return value", "return value + 1");
    fs::write(&source, original).unwrap();
    if two_files {
        fs::write(&helper_path, "def helper(value):\n    return value * 7\n").unwrap();
    }
    let bin_dir = indexer_bin_dir();
    let with_indexer_path = std::env::join_paths([bin_dir, git_dir.as_path()]).unwrap();
    let indexer_exe = bin_dir.join("semctx");

    let run = |exe: &Path, args: &[&str], path: &std::ffi::OsStr| -> Output {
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
            .env("PATH", path)
            .args(args)
            .output()
            .unwrap()
    };
    let git = |args: &[&str]| -> String {
        let out = run(&git_dir.join("git"), args, git_dir.as_os_str());
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let native = |args: &[&str]| {
        run(
            Path::new(env!("CARGO_BIN_EXE_semctx")),
            args,
            git_dir.as_os_str(),
        )
    };
    let bytes = || (fs::read(&database).unwrap(), fs::read(&state).unwrap());
    let restore = |saved: &(Vec<u8>, Vec<u8>)| {
        fs::write(&database, &saved.0).unwrap();
        fs::write(&state, &saved.1).unwrap();
    };
    let normalize = |out: Output| -> Value {
        assert!(out.status.success(), "{out:?}");
        let output: Value = serde_json::from_slice(&out.stdout).unwrap();
        let baseline: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        let stamp = baseline["recordedAt"].as_str().unwrap();
        assert!(is_iso_millis(stamp), "{stamp}");
        let (_, _, control, plane) = inspect_db(&database);
        assert_eq!(control["capturedAt"], stamp);
        assert_eq!(plane["capturedAt"], stamp);
        assert_eq!(output["freshnessSeal"]["indexedAt"], stamp);
        assert_eq!(
            output["freshnessSeal"]["headAtCapture"],
            baseline["headCommit"]
        );
        assert_eq!(baseline["verdict"], "WARN");
        assert_eq!(output["verification"]["report"]["verdict"], "WARN");
        output
    };

    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    if two_files {
        git(&["add", "-f", ".gitignore", "helpers.py", "service.py"]);
    } else {
        git(&["add", "-f", ".gitignore", "service.py"]);
    }
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "fixture",
    ]);
    assert!(native(&["index", "--record", "--json"]).status.success());
    let task_out = native(&["task", "create", "--text", "Inspect service", "--json"]);
    assert!(task_out.status.success(), "{task_out:?}");
    let task: Value = serde_json::from_slice(&task_out.stdout).unwrap();
    let task_id = task["id"].as_str().unwrap().to_owned();
    let pack_out = native(&["context", "prepare", &task_id, "--json"]);
    assert!(pack_out.status.success(), "{pack_out:?}");
    let incumbent = bytes();
    let (saved_tasks, saved_packs, _, _) = inspect_db(&database);
    let prior_evidence: Value = serde_json::from_slice(&incumbent.1).unwrap();
    assert_eq!(prior_evidence["verdict"], "PASS");

    fs::write(&source, &replacement).unwrap();
    git(&["add", "service.py"]);
    fs::write(&source, replacement.replace("+ 1", "+ 2")).unwrap();
    assert_eq!(git(&["diff", "--name-only"]), "service.py\n");
    assert_eq!(
        native(&["index", "--record", "--json"]).status.code(),
        Some(1)
    );
    assert_eq!(bytes(), incumbent);
    git(&["restore", "--staged", "service.py"]);

    fs::write(
        &source,
        format!("{original}\ndef helper():\n    return 32\n"),
    )
    .unwrap();
    assert_eq!(
        native(&["index", "--record", "--json"]).status.code(),
        Some(1)
    );
    assert_eq!(bytes(), incumbent);
    let added = normalize(native(&["index", "--record", "--json"]));
    assert_eq!(added["indexed"], true);
    restore(&incumbent);

    fs::write(&source, &replacement).unwrap();
    if two_files {
        fs::write(&helper_path, "def helper(value):\n    return value * 8\n").unwrap();
        git(&["add", "service.py"]);
        let git_index = fs::read(root.join(".git/index")).unwrap();
        assert_eq!(
            native(&["index", "--record", "--json"]).status.code(),
            Some(1)
        );
        assert_eq!(bytes(), incumbent);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), git_index);
        git(&["restore", "--staged", "service.py"]);

        {
            let db = Connection::open(&database).unwrap();
            db.execute(
                "UPDATE meta SET value = '0' WHERE key = 'schema_version'",
                [],
            )
            .unwrap();
        }
        let unsupported_schema = bytes();
        assert_eq!(
            native(&["index", "--record", "--json"]).status.code(),
            Some(1)
        );
        assert_eq!(bytes(), unsupported_schema);
        restore(&incumbent);
        assert!(!native(&["index", "--json"]).status.success());
        assert_eq!(bytes(), incumbent);
    }

    fs::remove_file(&state).unwrap();
    assert_eq!(
        native(&["index", "--record", "--json"]).status.code(),
        Some(1)
    );
    assert_eq!(fs::read(&database).unwrap(), incumbent.0);
    assert!(!state.exists());
    restore(&incumbent);

    let plain_idx = run(&indexer_exe, &["index", "--json"], &with_indexer_path);
    assert!(plain_idx.status.success(), "{plain_idx:?}");
    let dirty_index_with_prior_state = bytes();
    assert_eq!(
        native(&["index", "--record", "--json"]).status.code(),
        Some(1)
    );
    assert_eq!(bytes(), dirty_index_with_prior_state);
    restore(&incumbent);

    if staged {
        if two_files {
            git(&["add", "helpers.py", "service.py"]);
        } else {
            git(&["add", "service.py"]);
        }
        assert_eq!(git(&["diff", "--name-only"]), "");
        assert_eq!(
            git(&["show", ":service.py"]),
            fs::read_to_string(&source).unwrap()
        );
        let refused = native(&["verify", "diff", "--staged", "--record", "--json"]);
        assert_eq!(refused.status.code(), Some(1));
        assert_eq!(bytes(), incumbent);
    }

    let git_index_before_recovery = fs::read(root.join(".git/index")).unwrap();
    let actual = normalize(native(&["index", "--record", "--json"]));
    assert_eq!(
        fs::read(root.join(".git/index")).unwrap(),
        git_index_before_recovery
    );
    if two_files {
        let current_evidence: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        assert_eq!(current_evidence["headCommit"], prior_evidence["headCommit"]);
        assert_eq!(
            current_evidence["headTreeHash"],
            prior_evidence["headTreeHash"]
        );
        for key in [
            "workingStateHash",
            "analyzedSourceHash",
            "contentStateHash",
            "repositoryStateHash",
        ] {
            assert_ne!(current_evidence[key], prior_evidence[key]);
        }
        assert_eq!(
            current_evidence["indexStateHash"],
            if staged {
                current_evidence["repositoryStateHash"].clone()
            } else {
                prior_evidence["indexStateHash"].clone()
            }
        );
        assert_eq!(
            actual["verification"]["report"]["changedFiles"],
            json!(["helpers.py", "service.py"])
        );
    }
    let (after_tasks, after_packs, _, _) = inspect_db(&database);
    assert_eq!(after_tasks, saved_tasks);
    assert_eq!(after_packs, saved_packs);

    if staged {
        assert_eq!(git(&["diff", "--name-only"]), "");
        let state_after = bytes();
        for flags in [
            &[][..],
            &["--json"],
            &["--strict", "--json"],
            &["--format", "github"],
        ] {
            let mut args = vec!["verify", "diff", "--staged"];
            args.extend_from_slice(flags);
            let out = native(&args);
            let code = if flags.contains(&"--strict") { 3 } else { 0 };
            assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
            assert_eq!(bytes(), state_after);
        }
        assert_eq!(
            native(&["verify", "diff", "--staged", "--record", "--json"])
                .status
                .code(),
            Some(1)
        );
        assert_eq!(bytes(), state_after);
    }

    assert!(native(&["verify", "diff", "--json"]).status.success());
    let recorded = bytes();
    let verification_index = fs::read(root.join(".git/index")).unwrap();
    for (flags, exit) in [
        (&[][..], 0),
        (&["--strict", "--json"][..], 3),
        (&["--format", "github"][..], 0),
    ] {
        std::thread::sleep(std::time::Duration::from_millis(2));
        let mut args = vec!["verify", "diff", "--record"];
        args.extend_from_slice(flags);
        let out = native(&args);
        assert_eq!(out.status.code(), Some(exit), "{args:?} {out:?}");
        let (cur_db, cur_state_bytes) = bytes();
        assert_eq!(cur_db, recorded.0);
        assert_eq!(
            fs::read(root.join(".git/index")).unwrap(),
            verification_index
        );
        let old_state: Value = serde_json::from_slice(&recorded.1).unwrap();
        let next_state: Value = serde_json::from_slice(&cur_state_bytes).unwrap();
        let ts = next_state["recordedAt"].as_str().unwrap();
        assert!(is_iso_millis(ts));
        assert_ne!(ts, old_state["recordedAt"].as_str().unwrap());
        assert_eq!(next_state["verdict"], "WARN");
        restore(&recorded);
    }

    if two_files {
        let orig_state = String::from_utf8(recorded.1.clone()).unwrap();
        let wrong_verdict = orig_state.replace("\"verdict\": \"WARN\"", "\"verdict\": \"PASS\"");
        for unsupported in [wrong_verdict, orig_state.trim().to_owned()] {
            fs::write(&state, &unsupported).unwrap();
            assert!(
                !native(&["verify", "diff", "--record", "--json"])
                    .status
                    .success()
            );
            assert_eq!(fs::read(&database).unwrap(), recorded.0);
            assert_eq!(fs::read_to_string(&state).unwrap(), unsupported);
            assert_eq!(
                fs::read(root.join(".git/index")).unwrap(),
                verification_index
            );
            restore(&recorded);
        }
    }

    for (cmd, expected_code) in [
        (&["status"][..], 0),
        (&["status", "--json"], 0),
        (&["index-health"], 2),
        (&["index-health", "--json"], 2),
        (&["index-health", "--json", "--summary"], 2),
    ] {
        let out = native(cmd);
        assert_eq!(out.status.code(), Some(expected_code), "{cmd:?} {out:?}");
        assert_eq!(bytes(), recorded);
    }

    fs::write(
        &source,
        format!("{replacement}\n# Further ordinary source change\n"),
    )
    .unwrap();
    for cmd in ["status", "index-health"] {
        let refused = native(&[cmd, "--json"]);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(refused.stdout.is_empty());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("outside native preview scope"));
        assert_eq!(bytes(), recorded);
    }
    assert!(
        !native(&["verify", "diff", "--record", "--json"])
            .status
            .success()
    );
    assert_eq!(bytes(), recorded);
    fs::write(&source, &replacement).unwrap();
    fs::remove_file(&state).unwrap();
    assert!(
        !native(&["verify", "diff", "--record", "--json"])
            .status
            .success()
    );
    assert_eq!(fs::read(&database).unwrap(), recorded.0);
    assert!(!state.exists());

    restore(&incumbent);
    let text_rec = native(&["index", "--record"]);
    assert!(text_rec.status.success(), "{text_rec:?}");
    let status = native(&["status", "--json"]);
    let status_json: Value = serde_json::from_slice(&status.stdout).unwrap();
    let seal = status_json["freshnessSeal"]["sealHash"].as_str().unwrap();
    assert!(String::from_utf8_lossy(&text_rec.stdout).contains(&format!("\nseal {seal}\n")));
}

#[test]
fn dirty_python_recovery_preserves_prior_state_on_preflight_refusal_without_bun() {
    check_recovery(false, false);
}

#[test]
fn staged_python_recovery_and_staged_verify_work_without_bun() {
    check_recovery(true, false);
}

#[test]
fn two_file_python_recovery_works_in_both_staging_modes_without_bun() {
    check_recovery(false, true);
    check_recovery(true, true);
}
