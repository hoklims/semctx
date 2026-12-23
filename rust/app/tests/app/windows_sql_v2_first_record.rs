#![cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "sql-v2-windows-first-record-proof"
))]

use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq)]
struct DbSnapshot {
    schema: Vec<(String, String)>,
    metadata: Vec<(String, String)>,
    nodes: Vec<(String, String, String)>,
    edges: Vec<(String, String, String, String)>,
    evidence: Vec<(String, String, String)>,
    claims: Vec<String>,
    task_frames: Vec<String>,
    context_packs: Vec<String>,
}

fn read_index(path: &Path) -> DbSnapshot {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let integrity: String = db
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");

    let mut schema = Vec::new();
    {
        let mut stmt = db
            .prepare("SELECT type, name FROM sqlite_schema ORDER BY type, name")
            .unwrap();
        for row in stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .unwrap()
        {
            schema.push(row.unwrap());
        }
    }

    let mut metadata = Vec::new();
    {
        let mut stmt = db
            .prepare("SELECT key, value FROM meta ORDER BY key")
            .unwrap();
        for row in stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .unwrap()
        {
            metadata.push(row.unwrap());
        }
    }

    let mut nodes = Vec::new();
    {
        let mut stmt = db
            .prepare("SELECT id, kind, name FROM nodes ORDER BY id")
            .unwrap();
        for row in stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
        {
            nodes.push(row.unwrap());
        }
    }

    let mut edges = Vec::new();
    {
        let mut stmt = db
            .prepare("SELECT id, kind, from_id, to_id FROM edges ORDER BY id")
            .unwrap();
        for row in stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .unwrap()
        {
            edges.push(row.unwrap());
        }
    }

    let mut evidence = Vec::new();
    {
        let mut stmt = db
            .prepare("SELECT id, file_path, source_kind FROM evidence ORDER BY id")
            .unwrap();
        for row in stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
        {
            evidence.push(row.unwrap());
        }
    }

    let mut claims = Vec::new();
    {
        let mut stmt = db.prepare("SELECT id FROM claims ORDER BY id").unwrap();
        for row in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
            claims.push(row.unwrap());
        }
    }

    let mut task_frames = Vec::new();
    {
        let mut stmt = db
            .prepare("SELECT id FROM task_frames ORDER BY id")
            .unwrap();
        for row in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
            task_frames.push(row.unwrap());
        }
    }

    let mut context_packs = Vec::new();
    {
        let mut stmt = db
            .prepare("SELECT id FROM context_packs ORDER BY id")
            .unwrap();
        for row in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
            context_packs.push(row.unwrap());
        }
    }

    DbSnapshot {
        schema,
        metadata,
        nodes,
        edges,
        evidence,
        claims,
        task_frames,
        context_packs,
    }
}

fn workspace_files(workspace: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(workspace).unwrap() {
        let entry = entry.unwrap();
        entries.insert(
            entry.file_name().to_string_lossy().into_owned(),
            fs::read(entry.path()).unwrap(),
        );
    }
    entries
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

fn verify_windows_sql_v2(ordinary: bool) {
    assert_eq!(std::env::consts::ARCH, "x86_64");
    let git_exe = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|directory| directory.join("git.exe"))
        .find(|candidate| candidate.is_file())
        .expect("Git is required for the fixture");
    let git_only =
        semctx_index_publication::canonical_repository_path(git_exe.parent().unwrap()).unwrap();
    for entry in ["bun.exe", "bun.cmd", "bun.bat"] {
        assert!(!git_only.join(entry).exists(), "unexpected {entry}");
    }

    let scratch = tempfile::tempdir().unwrap();
    let temporary = semctx_index_publication::canonical_repository_path(scratch.path()).unwrap();
    let root = temporary.join("sql fixture");
    let workspace = root.join(".semctx");
    let database = workspace.join("semctx.db");
    let state = workspace.join("verification-state.json");
    let git_config = temporary.join("gitconfig");
    fs::write(&git_config, "").unwrap();

    let run_git = |args: &[&str]| -> String {
        let mut command = Command::new(&git_exe);
        for (name, _) in std::env::vars_os() {
            let key = name.to_string_lossy().to_ascii_uppercase();
            if key == "GIT" || key.starts_with("GIT_") || key.starts_with("GCM_") {
                command.env_remove(&name);
            }
        }
        let output = command
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .args(["-c", "maintenance.auto=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };

    let migration = "migrations/schema.sql";
    fs::create_dir_all(root.join("migrations")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::write(
        root.join(migration),
        "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each café account is unique.\n",
    )
    .unwrap();
    fs::write(root.join("docs/guide.md"), "# Excluded guide\n").unwrap();
    run_git(&["init", "--template=", "-q"]);
    run_git(&["config", "core.autocrlf", "false"]);
    fs::create_dir_all(root.join(".git/hooks")).unwrap();
    fs::create_dir_all(root.join(".git/info")).unwrap();
    fs::write(root.join(".git/info/exclude"), "/.semctx/\n").unwrap();
    run_git(&["add", "--", migration, "docs/guide.md"]);
    run_git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        "schema",
    ]);

    let configuration = workspace.join("config.json");
    let mut policy: Value = serde_json::from_str(include_str!(
        "../../../../packages/core/src/config-defaults-v1.json"
    ))
    .unwrap();
    policy["version"] = json!(2);
    policy["selectionMode"] = json!("globs-v1");
    policy["include"] = json!([migration]);
    policy["docsDirs"] = json!([]);
    policy["languages"] = json!({
        "typescript": "off",
        "python": "off",
        "markdown": "off",
        "sql": "on"
    });
    fs::write(&configuration, policy.to_string()).unwrap();

    let run_semctx = |args: &[&str], path: &Path| -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_semctx"));
        for (name, _) in std::env::vars_os() {
            let key = name.to_string_lossy().to_ascii_uppercase();
            if key == "GIT" || key.starts_with("GIT_") || key.starts_with("GCM_") {
                command.env_remove(&name);
            }
        }
        command
            .current_dir(&temporary)
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("PATH", path)
            .env("NO_COLOR", "1")
            .args(args)
            .output()
            .unwrap()
    };

    let root_str = root.to_str().unwrap();
    let record = |as_json: bool| {
        let mut args = vec!["index", "--record"];
        if as_json {
            args.push("--json");
        }
        args.extend(["--root", root_str]);
        if !ordinary {
            args.push("--sql-v2-first-record-preview");
        }
        run_semctx(&args, &git_only)
    };
    let plain_args = ["index", "--json", "--root", root_str];
    let plain = || run_semctx(&plain_args, &git_only);
    let refuse_preview = |output: Output| {
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("outside native preview scope"),
            "{output:?}"
        );
    };

    let mut mixed = policy.clone();
    mixed["include"] = json!([migration, "docs/guide.md"]);
    mixed["docsDirs"] = json!(["docs"]);
    mixed["languages"]["markdown"] = json!("on");
    let mixed_raw = mixed.to_string();
    fs::write(&configuration, &mixed_raw).unwrap();
    refuse_preview(record(true));
    if ordinary {
        refuse_preview(plain());
    }
    assert_eq!(
        workspace_files(&workspace).keys().collect::<Vec<_>>(),
        vec!["config.json"]
    );
    assert_eq!(fs::read_to_string(&configuration).unwrap(), mixed_raw);
    fs::write(&configuration, policy.to_string()).unwrap();
    assert_eq!(
        run_git(&["--no-optional-locks", "status", "--porcelain"]),
        ""
    );
    assert!(!database.exists() && !state.exists());

    for suffix in ["-wal", "-shm", "-journal"] {
        let journal = PathBuf::from(format!("{}{}", database.display(), suffix));
        fs::write(&journal, "incumbent journal").unwrap();
        refuse_preview(record(true));
        if ordinary {
            refuse_preview(plain());
        }
        assert!(!database.exists() && !state.exists());
        assert_eq!(fs::read_to_string(&journal).unwrap(), "incumbent journal");
        fs::remove_file(journal).unwrap();
    }

    if ordinary {
        let source = root.join(migration);
        let original = fs::read(&source).unwrap();
        let mut edited = original.clone();
        edited.extend_from_slice(b"-- tracked edit\n");
        let git_index = fs::read(root.join(".git/index")).unwrap();
        fs::write(&source, &edited).unwrap();
        refuse_preview(record(true));
        refuse_preview(plain());
        assert_eq!(
            workspace_files(&workspace).keys().collect::<Vec<_>>(),
            vec!["config.json"]
        );
        assert_eq!(fs::read(&source).unwrap(), edited);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), git_index);
        let indexed_entries = run_git(&["ls-files", "--stage", "-z"]);
        fs::write(&source, &original).unwrap();
        run_git(&["update-index", "--refresh"]);
        assert_eq!(run_git(&["ls-files", "--stage", "-z"]), indexed_entries);

        let inputs = [
            configuration.clone(),
            source.clone(),
            root.join("docs/guide.md"),
            root.join(".git/index"),
        ];
        let input_bytes: Vec<_> = inputs.iter().map(|p| fs::read(p).unwrap()).collect();
        let native_plain = plain();
        assert!(native_plain.status.success(), "{native_plain:?}");
        assert!(native_plain.stderr.is_empty(), "{native_plain:?}");
        let plain_payload: Value = serde_json::from_slice(&native_plain.stdout).unwrap();
        assert_eq!(plain_payload["indexed"], true);
        assert!(plain_payload.get("verification").is_none());
        let plain_time = plain_payload["freshnessSeal"]["indexedAt"]
            .as_str()
            .unwrap();
        assert!(is_iso_millis(plain_time), "{plain_time}");
        assert_eq!(
            workspace_files(&workspace).keys().collect::<Vec<_>>(),
            vec!["config.json", "semctx.db"]
        );
        let after_inputs: Vec<_> = inputs.iter().map(|p| fs::read(p).unwrap()).collect();
        assert_eq!(after_inputs, input_bytes);
        let plain_index = read_index(&database);
        assert_eq!(plain_index.metadata.len(), 10);
        let plain_db_bytes = fs::read(&database).unwrap();
        refuse_preview(plain());
        assert_eq!(fs::read(&database).unwrap(), plain_db_bytes);
        fs::remove_file(&database).unwrap();
    }

    let native = record(true);
    assert!(native.status.success(), "{native:?}");
    assert!(native.stderr.is_empty(), "{native:?}");
    let payload: Value = serde_json::from_slice(&native.stdout).unwrap();
    let captured_at = payload["freshnessSeal"]["indexedAt"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(is_iso_millis(&captured_at), "{captured_at}");
    assert_eq!(payload["indexed"], true);
    assert_eq!(payload["nodes"], 3);
    assert_eq!(payload["edges"], 2);
    assert_eq!(payload["evidence"], 2);
    assert_eq!(payload["claims"], 0);
    assert_eq!(
        payload["nodeKinds"],
        json!({"invariant": 1, "migration": 1, "repository": 1})
    );
    assert_eq!(payload["claimKinds"], json!({}));
    assert_eq!(payload["verification"]["recorded"], true);
    assert_eq!(payload["verification"]["report"]["verdict"], "PASS");
    assert_eq!(
        workspace_files(&workspace).keys().collect::<Vec<_>>(),
        vec!["config.json", "semctx.db", "verification-state.json"]
    );
    let native_state = fs::read_to_string(&state).unwrap();
    let state_json: Value = serde_json::from_str(&native_state).unwrap();
    assert_eq!(state_json["version"], 3);
    assert_eq!(state_json["verdict"], "PASS");
    assert_eq!(state_json["recordedAt"], captured_at);
    let native_index = read_index(&database);
    assert_eq!(native_index.metadata.len(), 10);

    if cfg!(not(
        feature = "sql-v2-windows-ordinary-repeat-record-preview"
    )) {
        let db_bytes = fs::read(&database).unwrap();
        refuse_preview(record(true));
        assert_eq!(fs::read(&database).unwrap(), db_bytes);
        assert_eq!(fs::read_to_string(&state).unwrap(), native_state);
    }

    let status_cmd = |requested_root: &str| {
        run_semctx(&["status", "--json", "--root", requested_root], &git_only)
    };
    let tracked = [
        configuration.clone(),
        database.clone(),
        state.clone(),
        root.join(migration),
        root.join("docs/guide.md"),
        root.join(".git/index"),
    ];
    let snapshot = || -> (BTreeMap<String, Vec<u8>>, Vec<Vec<u8>>) {
        (
            workspace_files(&workspace),
            tracked.iter().map(|p| fs::read(p).unwrap()).collect(),
        )
    };
    let check_status_refusal = |requested_root: &str| {
        let before = snapshot();
        refuse_preview(status_cmd(requested_root));
        assert_eq!(snapshot(), before);
    };

    if ordinary {
        let initial = snapshot();
        let actual = status_cmd(root_str);
        assert!(actual.status.success(), "{actual:?}");
        assert!(actual.stderr.is_empty(), "{actual:?}");
        let status_json: Value = serde_json::from_slice(&actual.stdout).unwrap();
        assert_eq!(status_json["verdict"], "FRESH");
        assert_eq!(snapshot(), initial);

        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar = PathBuf::from(format!("{}{}", database.display(), suffix));
            fs::write(&sidecar, "incumbent journal").unwrap();
            let before = workspace_files(&workspace);
            refuse_preview(status_cmd(root_str));
            assert_eq!(workspace_files(&workspace), before);
            assert_eq!(fs::read_to_string(&sidecar).unwrap(), "incumbent journal");
            fs::remove_file(sidecar).unwrap();
        }

        fs::write(&state, native_state.replace("\"PASS\"", "\"WARN\"")).unwrap();
        check_status_refusal(root_str);
        fs::write(&state, &native_state).unwrap();

        let excluded = root.join("docs/guide.md");
        let original_excluded = fs::read(&excluded).unwrap();
        let mut dirty_excluded = original_excluded.clone();
        dirty_excluded.extend_from_slice(b"Excluded edit\n");
        fs::write(&excluded, dirty_excluded).unwrap();
        let past = UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
        fs::OpenOptions::new()
            .write(true)
            .open(root.join(migration))
            .unwrap()
            .set_modified(past)
            .unwrap();
        check_status_refusal(root_str);
        fs::write(&excluded, original_excluded).unwrap();

        let semantic = workspace.join("semantic");
        fs::create_dir(&semantic).unwrap();
        let before = workspace_files(&workspace);
        refuse_preview(status_cmd(root_str));
        assert_eq!(workspace_files(&workspace), before);
        fs::remove_dir(semantic).unwrap();

        let alias = temporary.join("status-parent-junction");
        let junction = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&alias)
            .arg(&temporary)
            .output()
            .unwrap();
        assert!(junction.status.success(), "{junction:?}");
        check_status_refusal(alias.join("sql fixture").to_str().unwrap());
        fs::remove_dir(&alias).unwrap();

        let saved_db = fs::read(&database).unwrap();
        let saved_state = fs::read(&state).unwrap();
        let config_bytes = fs::read(&configuration).unwrap();
        let git_index_bytes = fs::read(root.join(".git/index")).unwrap();
        fs::remove_file(&database).unwrap();
        fs::remove_file(&state).unwrap();
        let text = record(false);
        assert!(text.status.success(), "{text:?}");
        assert!(text.stderr.is_empty(), "{text:?}");
        let text_state: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        let text_time = text_state["recordedAt"].as_str().unwrap();
        assert!(is_iso_millis(text_time));
        let text_index = read_index(&database);
        assert!(
            text_index
                .metadata
                .iter()
                .any(|(k, v)| k == "indexed_at" && v == text_time)
        );
        assert_eq!(fs::read(&configuration).unwrap(), config_bytes);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), git_index_bytes);
        fs::write(&database, &saved_db).unwrap();
        fs::write(&state, &saved_state).unwrap();
    } else {
        check_status_refusal(root_str);
    }

    if ordinary {
        let commands = [vec!["status"], vec!["index-health"], vec!["verify", "diff"]];
        let stable = workspace_files(&workspace);
        let read_native = |command: &[&str], extra: &[&str], json_flag: bool| {
            let mut argv = command.to_vec();
            if json_flag {
                argv.push("--json");
            }
            argv.extend(["--root", root_str]);
            argv.extend_from_slice(extra);
            run_semctx(&argv, &git_only)
        };
        for command in &commands {
            let expected_code = if command == &["index-health"] { 2 } else { 0 };
            let readback = read_native(command, &[], true);
            assert_eq!(
                readback.status.code(),
                Some(expected_code),
                "{command:?} {readback:?}"
            );
            assert!(readback.stderr.is_empty(), "{readback:?}");
            let report: Value = serde_json::from_slice(&readback.stdout).unwrap();
            match command[0] {
                "status" => assert_eq!(report["verdict"], "FRESH"),
                "index-health" => assert_eq!(report["coverage"]["status"], "partial"),
                _ => assert_eq!(report["verdict"], "PASS"),
            }
            assert_eq!(workspace_files(&workspace), stable);

            let text_out = read_native(command, &[], false);
            assert_eq!(
                text_out.status.code(),
                Some(expected_code),
                "{command:?} {text_out:?}"
            );
            assert!(text_out.stderr.is_empty(), "{text_out:?}");
            assert!(!text_out.stdout.is_empty(), "{text_out:?}");
            assert_eq!(workspace_files(&workspace), stable);
        }

        for flags in [&["--record"][..], &["--staged"], &["--base", "HEAD"]] {
            refuse_preview(read_native(&["verify", "diff"], flags, true));
            assert_eq!(workspace_files(&workspace), stable);
        }

        let assert_reads_refused = || {
            let before = workspace_files(&workspace);
            let git_before = run_git(&["--no-optional-locks", "status", "--porcelain"]);
            for command in &commands {
                refuse_preview(read_native(command, &[], true));
                assert_eq!(workspace_files(&workspace), before);
                assert_eq!(
                    run_git(&["--no-optional-locks", "status", "--porcelain"]),
                    git_before
                );
            }
        };

        let original_config = fs::read(&configuration).unwrap();
        let mut docs_cfg = policy.clone();
        docs_cfg["include"] = json!([migration, "docs/guide.md"]);
        docs_cfg["docsDirs"] = json!(["docs"]);
        docs_cfg["languages"]["markdown"] = json!("on");
        fs::write(&configuration, docs_cfg.to_string()).unwrap();
        assert_reads_refused();
        fs::write(&configuration, original_config).unwrap();

        let original_state = fs::read(&state).unwrap();
        let mut bad_state: Value = serde_json::from_slice(&original_state).unwrap();
        bad_state["headCommit"] = json!("0".repeat(40));
        fs::write(&state, bad_state.to_string()).unwrap();
        assert_reads_refused();
        fs::write(&state, original_state).unwrap();

        let sql = root.join(migration);
        let original_sql = fs::read_to_string(&sql).unwrap();
        fs::write(&sql, original_sql.replace("id integer", "id bigint")).unwrap();
        let dirty_git = run_git(&["--no-optional-locks", "status", "--porcelain"]);
        let dirty_native = read_native(&["verify", "diff"], &[], true);
        assert_eq!(dirty_native.status.code(), Some(3), "{dirty_native:?}");
        assert!(dirty_native.stderr.is_empty(), "{dirty_native:?}");
        let dirty_report: Value = serde_json::from_slice(&dirty_native.stdout).unwrap();
        assert_eq!(dirty_report["verdict"], "BLOCK");
        assert_eq!(dirty_report["changedFiles"], json!([migration]));
        assert!(
            dirty_report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|finding| finding["rule"] == "analysis_scope_incomplete")
        );
        assert_eq!(workspace_files(&workspace), stable);
        assert_eq!(
            run_git(&["--no-optional-locks", "status", "--porcelain"]),
            dirty_git
        );

        run_git(&["add", "--", migration]);
        assert_reads_refused();
        run_git(&["restore", "--staged", "--", migration]);
        fs::write(&sql, format!("{original_sql}-- worktree change\n")).unwrap();
        assert_reads_refused();
        fs::write(&sql, original_sql).unwrap();

        let checkpointed = fs::read(&database).unwrap();
        let wal = PathBuf::from(format!("{}-wal", database.display()));
        let shm = PathBuf::from(format!("{}-shm", database.display()));
        {
            let writer = Connection::open(&database).unwrap();
            let mode: String = writer
                .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode, "wal");
            writer
                .execute_batch("PRAGMA wal_autocheckpoint=0; INSERT INTO meta VALUES('sql_v2_writer_witness','held'); BEGIN IMMEDIATE;")
                .unwrap();
            assert!(fs::read(&wal).unwrap().len() > 32);
            assert!(shm.exists());
            assert_reads_refused();
            writer.execute_batch("ROLLBACK;").unwrap();
            let busy: i64 = writer
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
                .unwrap();
            assert_eq!(busy, 0);
        }
        if wal.exists() {
            fs::rename(&wal, temporary.join("witness.wal")).unwrap();
        }
        if shm.exists() {
            fs::rename(&shm, temporary.join("witness.shm")).unwrap();
        }
        assert_eq!(&fs::read(&database).unwrap()[18..20], &[2, 2]);
        assert_reads_refused();
        fs::write(&database, checkpointed).unwrap();
        assert_eq!(workspace_files(&workspace), stable);
        assert_eq!(
            run_git(&["--no-optional-locks", "status", "--porcelain"]),
            ""
        );
    }

    if ordinary || cfg!(feature = "sql-v2-windows-ordinary-repeat-record-preview") {
        {
            let seed = Connection::open(&database).unwrap();
            seed.execute(
                "INSERT INTO task_frames VALUES (?, ?, ?, ?)",
                ["task-repeat", "Inspect migration", "{}", &captured_at],
            )
            .unwrap();
            seed.execute(
                "INSERT INTO context_packs VALUES (?, ?, ?, ?)",
                ["pack-repeat", "task-repeat", "{}", &captured_at],
            )
            .unwrap();
        }
        let before_index = read_index(&database);
        let before_database = fs::read(&database).unwrap();
        let before_state = fs::read_to_string(&state).unwrap();

        let mut forged_state: Value = serde_json::from_str(&before_state).unwrap();
        forged_state["headCommit"] = json!("0".repeat(40));
        fs::write(&state, forged_state.to_string()).unwrap();
        refuse_preview(record(true));
        assert_eq!(fs::read(&database).unwrap(), before_database);
        fs::write(&state, &before_state).unwrap();

        {
            let altered = Connection::open(&database).unwrap();
            altered
                .execute("UPDATE meta SET value = '0' WHERE key = 'node_count'", [])
                .unwrap();
        }
        refuse_preview(record(true));
        assert_eq!(fs::read_to_string(&state).unwrap(), before_state);
        fs::write(&database, &before_database).unwrap();

        let untouched = [
            root.join(".git/index"),
            configuration,
            root.join(migration),
            root.join("docs/guide.md"),
        ];
        let original_inputs: Vec<_> = untouched.iter().map(|p| fs::read(p).unwrap()).collect();

        std::thread::sleep(std::time::Duration::from_millis(5));
        let repeated = record(true);
        assert!(repeated.status.success(), "{repeated:?}");
        assert!(repeated.stderr.is_empty(), "{repeated:?}");
        let repeated_payload: Value = serde_json::from_slice(&repeated.stdout).unwrap();
        let repeated_at = repeated_payload["freshnessSeal"]["indexedAt"]
            .as_str()
            .unwrap();
        assert_ne!(repeated_at, captured_at);
        let repeated_index = read_index(&database);
        assert_eq!(repeated_index.task_frames, before_index.task_frames);
        assert_eq!(repeated_index.context_packs, before_index.context_packs);
        assert_eq!(
            repeated_payload["verification"]["report"]["verdict"],
            "PASS"
        );
        assert_eq!(
            workspace_files(&workspace).keys().collect::<Vec<_>>(),
            vec!["config.json", "semctx.db", "verification-state.json"]
        );
        let after_untouched: Vec<_> = untouched.iter().map(|p| fs::read(p).unwrap()).collect();
        assert_eq!(after_untouched, original_inputs);
        let repeated_state: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        assert_eq!(repeated_state["recordedAt"], repeated_at);
        assert_eq!(
            run_git(&["--no-optional-locks", "status", "--porcelain"]),
            ""
        );
    }

    let _ = SystemTime::now();
}

#[test]
fn windows_sql_v2_first_record_works_without_bun() {
    verify_windows_sql_v2(false);
}

#[cfg(feature = "sql-v2-windows-ordinary-first-record-preview")]
#[test]
fn windows_sql_v2_ordinary_first_record_works_without_bun() {
    verify_windows_sql_v2(true);
}
