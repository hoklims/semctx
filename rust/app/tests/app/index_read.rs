#![cfg(feature = "native-only")]

use rusqlite::Connection;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Output};

#[cfg(any(unix, windows))]
#[path = "index_read/impact_typescript.rs"]
mod impact_typescript;

fn native_bin_dir() -> &'static Path {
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
            fs::copy(
                env!("CARGO_BIN_EXE_semctx"),
                dir.path()
                    .join(format!("semctx{}", std::env::consts::EXE_SUFFIX)),
            )
            .unwrap();
            dir
        })
        .path()
}

fn path_without_bun(bin_dir: &Path) -> OsString {
    let bun_name = format!("bun{}", std::env::consts::EXE_SUFFIX);
    let filtered = std::iter::once(bin_dir.to_path_buf()).chain(
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .filter(|dir| !dir.join(&bun_name).exists()),
    );
    std::env::join_paths(filtered).unwrap()
}

fn workspace_bytes(workspace: &Path, excluded: &[&str]) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(workspace)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.file_type().unwrap().is_file())
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            (!excluded.contains(&name.as_str())).then(|| (name, fs::read(entry.path()).unwrap()))
        })
        .collect()
}

fn empty_git_config() -> tempfile::NamedTempFile {
    // Git for Windows reports "unknown error occurred while reading the configuration files" when GIT_CONFIG_GLOBAL uses a \\?\ prefix from std::fs::canonicalize.
    tempfile::NamedTempFile::new().unwrap()
}

#[cfg(windows)]
fn locked_shm_identity(path: &Path) -> (u64, std::time::SystemTime) {
    // Windows error 33 (ERROR_LOCK_VIOLATION): SQLite's WAL byte-range lock on the -shm file rejects ReadFile of the locked region, including from the process that holds the lock. Length and modification time do not read those bytes.
    let meta = fs::metadata(path).unwrap();
    (meta.len(), meta.modified().unwrap())
}

fn command_words(command: &str) -> Vec<&'static str> {
    match command {
        "verify" => vec!["verify", "diff"],
        "impact" => vec!["impact", "diff"],
        "status" => vec!["status"],
        "index-health" => vec!["index-health"],
        "inspect" => vec!["inspect"],
        other => panic!("unexpected command {other}"),
    }
}

#[test]
fn checkpointed_sql_and_markdown_read_commands_work_natively_without_bun() {
    let temp = tempfile::tempdir().unwrap();
    let temp_root = temp.path().canonicalize().unwrap();
    let root = temp_root.join("sql repository");
    let workspace = root.join(".semctx");
    let git_config_file = empty_git_config();
    let git_config = git_config_file.path().to_path_buf();
    fs::create_dir(&root).unwrap();
    let bin_dir = native_bin_dir();
    let native_exe = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    let native_path = path_without_bun(bin_dir);

    let run = |args: &[&str], path: &OsString| -> Output {
        Command::new(&native_exe)
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", path)
            .args(args)
            .output()
            .unwrap()
    };
    let native_json = |command: &str, args: &[&str]| {
        let argv = if command == "inspect" {
            let mut argv = vec!["inspect"];
            argv.extend_from_slice(args);
            argv.extend_from_slice(&["--root", root.to_str().unwrap(), "--json"]);
            argv
        } else {
            let mut argv = command_words(command);
            argv.extend_from_slice(&["--root", root.to_str().unwrap(), "--json"]);
            argv.extend_from_slice(args);
            argv
        };
        if argv.is_empty() {
            unreachable!();
        }
        run(&argv, &native_path)
    };
    let native_text = |command: &str, args: &[&str]| {
        let mut argv = command_words(command);
        argv.extend_from_slice(args);
        argv.extend_from_slice(&["--root", root.to_str().unwrap()]);
        run(&argv, &native_path)
    };
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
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
        output
    };
    let call_index = std::cell::Cell::new(0_usize);
    let check_read = |command: &str, code: i32, args: &[&str]| {
        let step = call_index.get() + 1;
        call_index.set(step);
        let before = workspace_bytes(&workspace, &[]);
        let output = native_json(command, args);
        assert_eq!(
            output.status.code(),
            Some(code),
            "step={step} {command} {args:?} {output:?}"
        );
        if code == 1 {
            assert!(!output.stderr.is_empty(), "step={step} {command} {args:?}");
        } else if code == 0 {
            assert!(
                output.stderr.is_empty(),
                "step={step} {command} {args:?} {output:?}"
            );
        }
        assert_eq!(workspace_bytes(&workspace, &[]), before);
        output
    };
    let check_text = |command: &str, code: i32, args: &[&str]| {
        let before = workspace_bytes(&workspace, &[]);
        let output = native_text(command, args);
        assert_eq!(
            output.status.code(),
            Some(code),
            "{command} {args:?} {output:?}"
        );
        assert_eq!(workspace_bytes(&workspace, &[]), before);
        assert!(!output.stdout.is_empty() || code != 0);
        output
    };
    let assert_refusal = |command: &str, args: &[&str]| {
        let output = native_json(command, args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{command} {args:?} {output:?}"
        );
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("outside native preview scope"));
    };

    fs::write(
        root.join(".gitignore"),
        ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n",
    )
    .unwrap();
    let migration = root.join("001.sql");
    let second_migration = root.join("002.sql");
    fs::write(
        &migration,
        "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n",
    )
    .unwrap();
    fs::write(&second_migration, "CREATE TABLE invoice (id integer);\n").unwrap();
    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "fixture"]);
    let setup = run(&["init", "--json"], &native_path);
    assert!(setup.status.success(), "{setup:?}");
    git(&["add", "-f", ".gitignore", ".semctx/config.json"]);
    git(&["commit", "-qm", "initialize"]);
    let indexed = run(&["index", "--record", "--json"], &native_path);
    assert!(indexed.status.success(), "{indexed:?}");

    let status: Value = serde_json::from_slice(&check_read("status", 0, &[]).stdout).unwrap();
    assert_eq!(status["verdict"], "FRESH");
    check_text("status", 0, &[]);
    check_read("index-health", 2, &[]);
    check_text("index-health", 2, &[]);
    check_read("index-health", 2, &["--summary"]);
    check_read(
        "index-health",
        2,
        &["--section", "candidates", "--limit", "1"],
    );
    let verify: Value = serde_json::from_slice(&check_read("verify", 0, &[]).stdout).unwrap();
    assert_eq!(verify["verdict"], "PASS");

    let baseline = workspace.join("verification-state.json");
    let previous: Value = serde_json::from_slice(&fs::read(&baseline).unwrap()).unwrap();
    let before = workspace_bytes(&workspace, &[]);
    let recorded_verify = native_json("verify", &["--record"]);
    assert!(recorded_verify.status.success(), "{recorded_verify:?}");
    let next: Value = serde_json::from_slice(&fs::read(&baseline).unwrap()).unwrap();
    assert_eq!(next["version"], previous["version"]);
    assert_eq!(next["indexStateHash"], previous["indexStateHash"]);
    assert_eq!(
        workspace_bytes(&workspace, &["verification-state.json"]),
        workspace_bytes_without(&before, "verification-state.json")
    );

    check_read("impact", 0, &[]);
    check_text("impact", 0, &[]);
    check_text("impact", 0, &["--format", "text", "--json"]);
    let head = String::from_utf8(git(&["rev-parse", "--verify", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_owned();
    for flags in [
        &["--staged"][..],
        &["--staged", "--head", "HEAD"],
        &["--head", &head],
        &["--base", "HEAD"],
        &["--base", &head, "--head", "HEAD"],
    ] {
        check_read("impact", 0, flags);
        check_text("impact", 0, flags);
    }
    assert_refusal("impact", &["--base", "HEAD~1"]);
    assert_refusal("impact", &["--staged", "--base", "HEAD"]);
    let staged_report = temp_root.join("staged impact report.json");
    assert_refusal(
        "impact",
        &["--staged", "--output", staged_report.to_str().unwrap()],
    );
    assert!(!staged_report.exists());

    compare_impact_output(&root, &workspace, &temp_root, &native_path);

    let saved_baseline = fs::read(&baseline).unwrap();
    fs::remove_file(&baseline).unwrap();
    check_read("impact", 0, &[]);
    fs::write(&baseline, &saved_baseline).unwrap();
    let original_migration = fs::read_to_string(&migration).unwrap();
    let original_second = fs::read_to_string(&second_migration).unwrap();
    fs::write(
        &migration,
        original_migration.replace("id integer", "id bigint"),
    )
    .unwrap();
    let local_report: Value = serde_json::from_slice(&check_read("impact", 0, &[]).stdout).unwrap();
    assert_eq!(local_report["analysis"]["binding"]["rangeSide"], "old");
    assert_eq!(
        local_report["analysis"]["binding"]["freshness"]["verdict"],
        "UNSEALED"
    );
    assert_eq!(local_report["exposedClaims"][0]["exposure"], "possible");
    check_text("impact", 0, &[]);
    fs::write(
        &second_migration,
        format!("{original_second}ALTER TABLE invoice ADD COLUMN total integer;\n"),
    )
    .unwrap();
    check_read("impact", 0, &["--head", "HEAD"]);
    check_text("impact", 0, &[]);
    let dirty_output = temp_root.join("dirty impact.json");
    assert_refusal("impact", &["--output", dirty_output.to_str().unwrap()]);
    assert!(!dirty_output.exists());
    fs::remove_file(&baseline).unwrap();
    assert_refusal("impact", &[]);
    fs::write(&baseline, &saved_baseline).unwrap();
    fs::write(&migration, &original_migration).unwrap();
    fs::write(&second_migration, &original_second).unwrap();

    check_read("inspect", 0, &["any", ""]);
    check_read("inspect", 0, &["invariant", "ACCOUNT"]);
    check_read("inspect", 0, &["symbol", "account"]);
    check_text("inspect", 0, &["any", ""]);
    check_text("inspect", 0, &["symbol", "missing"]);
    git(&["commit", "--allow-empty", "-qm", "head changed"]);
    check_read("status", 3, &[]);
    check_text("status", 3, &[]);
    check_read("index-health", 3, &[]);
    check_text("index-health", 3, &[]);

    let database = workspace.join("semctx.db");
    let sidecars = ["semctx.db-wal", "semctx.db-shm"];
    {
        let connection = Connection::open(&database).unwrap();
        connection
            .execute_batch("PRAGMA journal_mode = WAL;")
            .unwrap();
    }
    let durable_before = workspace_bytes(&workspace, &sidecars);
    {
        let writable = Connection::open(&database).unwrap();
        writable
            .execute_batch(
                "BEGIN IMMEDIATE; UPDATE meta SET value = 'temporary' WHERE key = 'indexed_at';",
            )
            .unwrap();
        let wal = workspace.join("semctx.db-wal");
        let shm = workspace.join("semctx.db-shm");
        assert!(wal.is_file() && shm.is_file());
        let wal_bytes = fs::read(&wal).unwrap();
        #[cfg(windows)]
        let shm_before = locked_shm_identity(&shm);
        #[cfg(not(windows))]
        let shm_bytes = fs::read(&shm).unwrap();
        for command in ["status", "index-health", "verify"] {
            let output = native_json(command, &[]);
            assert_eq!(output.status.code(), Some(1), "{command} {output:?}");
            assert!(output.stdout.is_empty());
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("[STORE_ERROR] ActiveSidecars")
            );
        }
        assert_refusal("impact", &[]);
        assert_eq!(fs::read(&wal).unwrap(), wal_bytes);
        #[cfg(windows)]
        assert_eq!(locked_shm_identity(&shm), shm_before);
        #[cfg(not(windows))]
        assert_eq!(fs::read(&shm).unwrap(), shm_bytes);
        writable.execute_batch("ROLLBACK;").unwrap();
    }
    assert_eq!(workspace_bytes(&workspace, &sidecars), durable_before);
    {
        let cleanup = Connection::open(&database).unwrap();
        cleanup
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")
            .unwrap();
    }

    fs::write(&migration, "CREATE TABLE account_new (id integer);\n").unwrap();
    let indexed_dirty = run(&["index", "--record", "--json"], &native_path);
    assert!(indexed_dirty.status.success(), "{indexed_dirty:?}");
    let dirty_status: Value = serde_json::from_slice(&check_read("status", 0, &[]).stdout).unwrap();
    assert_eq!(dirty_status["verdict"], "DIRTY_KNOWN");
    let baseline = workspace.join("verification-state.json");
    let dirty_baseline_before = fs::read(&baseline).unwrap();
    check_read("verify", 0, &[]);
    fs::remove_file(&baseline).unwrap();
    let rec = native_json("verify", &["--record"]);
    assert!(rec.status.success(), "{rec:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&baseline).unwrap()).unwrap()["indexStateHash"],
        serde_json::from_slice::<Value>(&dirty_baseline_before).unwrap()["indexStateHash"]
    );
    check_read("status", 0, &[]);
    check_text("status", 0, &[]);
    check_read("index-health", 2, &[]);
    check_text("index-health", 2, &[]);
    check_read("index-health", 2, &["--summary"]);

    let hunk_key = "control_observed_hunks_v1";
    let hunks_raw: String = {
        let db = Connection::open(&database).unwrap();
        let prior: String = db
            .query_row("SELECT value FROM meta WHERE key = ?", [hunk_key], |r| {
                r.get(0)
            })
            .unwrap();
        let mut parsed: Value = serde_json::from_str(&prior).unwrap();
        parsed["hunks"] = Value::Array(Vec::new());
        db.execute(
            "UPDATE meta SET value = ? WHERE key = ?",
            [parsed.to_string(), hunk_key.to_owned()],
        )
        .unwrap();
        prior
    };
    let status_invalid: Value = serde_json::from_slice(&native_json("status", &[]).stdout).unwrap();
    assert_eq!(status_invalid["verdict"], "UNSEALED");
    assert_eq!(status_invalid["canRunHighRiskControl"], false);
    assert_eq!(
        status_invalid["reasons"],
        serde_json::json!(["INDEX_SNAPSHOT_INVALID"])
    );
    assert!(status_invalid["freshnessSeal"].is_null());
    let health_invalid: Value =
        serde_json::from_slice(&native_json("index-health", &[]).stdout).unwrap();
    assert_eq!(health_invalid["binding"]["status"], "valid");
    assert_eq!(health_invalid["freshness"]["verdict"], "UNSEALED");
    assert_eq!(health_invalid["freshness"]["canRunHighRiskControl"], false);
    assert_eq!(
        health_invalid["freshness"]["reasons"],
        serde_json::json!(["INDEX_SNAPSHOT_INVALID"])
    );
    assert_eq!(health_invalid["coverage"]["status"], "insufficient");
    assert_eq!(
        health_invalid["reasonSummary"],
        serde_json::json!(["CURRENT_STATE_UNSEALED", "NEGATIVE_COMPLETENESS_MISSING"])
    );
    {
        let db = Connection::open(&database).unwrap();
        db.execute(
            "UPDATE meta SET value = ? WHERE key = ?",
            [hunks_raw, hunk_key.to_owned()],
        )
        .unwrap();
    }

    fs::write(&migration, "CREATE TABLE account_changed (id integer);\n").unwrap();
    let stale_baseline = fs::read(&baseline).unwrap();
    check_read("status", 3, &[]);
    check_text("status", 3, &[]);
    check_read("verify", 0, &[]);
    let registry_key = "plane_a_unresolved_reference_index_v1";
    let prior_registry: String = {
        let db = Connection::open(&database).unwrap();
        let prior: String = db
            .query_row(
                "SELECT value FROM meta WHERE key = ?",
                [registry_key],
                |r| r.get(0),
            )
            .unwrap();
        db.execute("DELETE FROM meta WHERE key = ?", [registry_key])
            .unwrap();
        prior
    };
    let corrupted_record = native_json("verify", &["--record"]);
    assert_eq!(
        corrupted_record.status.code(),
        Some(3),
        "{corrupted_record:?}"
    );
    let corrupted_report: Value = serde_json::from_slice(&corrupted_record.stdout).unwrap();
    assert_eq!(corrupted_report["verdict"], "BLOCK");
    assert!(
        corrupted_report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| {
                f["rule"] == "index_binding_stale"
                    && f["message"]
                        .as_str()
                        .unwrap()
                        .contains("UNRESOLVED_REFERENCE_")
            })
    );
    let recorded_block: Value = serde_json::from_slice(&fs::read(&baseline).unwrap()).unwrap();
    assert_eq!(recorded_block["verdict"], "BLOCK");
    fs::write(&baseline, &stale_baseline).unwrap();
    {
        let db = Connection::open(&database).unwrap();
        db.execute(
            "INSERT INTO meta(key, value) VALUES (?, ?)",
            [registry_key.to_owned(), prior_registry],
        )
        .unwrap();
    }
    let repaired_record = native_json("verify", &["--record"]);
    assert!(repaired_record.status.success(), "{repaired_record:?}");
    let repaired_report: Value = serde_json::from_slice(&repaired_record.stdout).unwrap();
    assert!(
        repaired_report["unknowns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u
                .as_str()
                .unwrap()
                .contains("UNSEALED: SEMANTIC_LIFECYCLE_INVALID"))
    );
    git(&["restore", "--", "001.sql"]);

    fs::write(
        root.join(".gitattributes"),
        "001.sql filter=semctx-observation-test\n",
    )
    .unwrap();
    git(&["add", ".gitattributes"]);
    git(&["commit", "-qm", "attribute assignment"]);
    git(&[
        "config",
        "filter.semctx-observation-test.clean",
        "echo observed > .semctx/filter-invoked; cat",
    ]);
    fs::write(&migration, "CREATE TABLE changed (id integer);\n").unwrap();
    let filter_marker = workspace.join("filter-invoked");
    assert!(!filter_marker.exists());
    for command in ["status", "index-health"] {
        let output = native_json(command, &[]);
        assert_eq!(output.status.code(), Some(1), "{command} {output:?}");
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("[GIT_ERROR] unsupported Git conversion attributes")
        );
    }
    assert!(!filter_marker.exists());
    git(&[
        "--no-optional-locks",
        "diff",
        "--binary",
        "--no-ext-diff",
        "HEAD",
        "--",
        "001.sql",
    ]);
    assert!(filter_marker.exists());

    compare_markdown_verification(&temp_root, &git_config, &native_path);

    git(&["config", "--unset", "filter.semctx-observation-test.clean"]);
    git(&["rm", ".gitattributes"]);
    fs::write(&migration, "CREATE TABLE account (id integer);\n").unwrap();
    git(&["add", "001.sql"]);
    git(&["commit", "-qm", "plain SQL range base"]);
    fs::write(
        &migration,
        "CREATE TABLE account (id integer);\nCREATE TABLE audit (id integer);\n",
    )
    .unwrap();
    git(&["commit", "-qam", "committed SQL addition"]);
    git(&["tag", "impact-tip"]);
    assert!(
        run(&["index", "--record", "--json"], &native_path)
            .status
            .success()
    );
    let git_index = root.join(".git/index");
    let git_index_before = fs::read(&git_index).unwrap();
    check_read("impact", 0, &["--base", "HEAD~1"]);
    check_read("impact", 0, &["--base", "HEAD~1", "--head", "impact-tip"]);
    check_text("impact", 0, &["--base", "HEAD~1"]);
    check_read("impact", 1, &["--base", "HEAD~999"]);
    check_read("impact", 1, &["--base", "HEAD^{tree}", "--head", "missing"]);
    check_text("impact", 1, &["--base", "HEAD~1", "--head", "HEAD^{tree}"]);
    check_text("impact", 1, &["--base", "HEAD~1", "--head=-invalid-ref"]);
    assert_eq!(fs::read(&git_index).unwrap(), git_index_before);
}

fn workspace_bytes_without(
    bytes: &BTreeMap<String, Vec<u8>>,
    omitted: &str,
) -> BTreeMap<String, Vec<u8>> {
    bytes
        .iter()
        .filter(|(key, _)| key.as_str() != omitted)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn compare_impact_output(root: &Path, workspace: &Path, temp_root: &Path, native_path: &OsString) {
    let relative_file = Path::new(".semctx").join("impact report.json");
    let file = root.join(&relative_file);
    let external = temp_root.join("report destination");
    fs::create_dir(&external).unwrap();
    let outside_file = external.join("impact.json");
    let unrelated = external.join("unrelated.txt");
    fs::write(&unrelated, "unrelated bytes").unwrap();
    let git_config_file = empty_git_config();
    let git_config = git_config_file.path();

    let bin_dir = native_bin_dir();
    let native_path_exe = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    let run = |args: &[&str]| {
        Command::new(&native_path_exe)
            .current_dir(root)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", native_path)
            .args(args)
            .output()
            .unwrap()
    };
    let expected = run(&["impact", "diff", "--root", root.to_str().unwrap(), "--json"]);
    assert!(expected.status.success());

    for (argument, destination) in [
        (relative_file.to_str().unwrap(), file.as_path()),
        ("../report destination/impact.json", outside_file.as_path()),
    ] {
        let before = workspace_bytes(workspace, &["impact report.json"]);
        fs::write(destination, "prior durable report").unwrap();
        let mut old_file = fs::File::open(destination).unwrap();
        let output = run(&[
            "impact",
            "diff",
            "--root",
            root.to_str().unwrap(),
            "--json",
            "--output",
            argument,
        ]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(output.stdout, expected.stdout);
        let mut held_contents = String::new();
        old_file.read_to_string(&mut held_contents).unwrap();
        assert_eq!(held_contents, "prior durable report");
        assert_eq!(fs::read(destination).unwrap(), expected.stdout);
        assert_eq!(workspace_bytes(workspace, &["impact report.json"]), before);
        assert_eq!(fs::read_to_string(&unrelated).unwrap(), "unrelated bytes");
    }
    fs::remove_file(&file).unwrap();
    let text_out = run(&[
        "impact",
        "diff",
        "--root",
        root.to_str().unwrap(),
        "--output",
        relative_file.to_str().unwrap(),
        "--format",
        "text",
    ]);
    assert!(text_out.status.success(), "{text_out:?}");
    assert!(String::from_utf8_lossy(&text_out.stdout).contains("Change impact"));
    assert_eq!(fs::read(&file).unwrap(), expected.stdout);
    fs::remove_file(&file).unwrap();
    let missing_arg = run(&[
        "impact",
        "diff",
        "--root",
        root.to_str().unwrap(),
        "--json",
        "--output",
    ]);
    assert_eq!(missing_arg.status.code(), Some(0));
    assert!(!file.exists());

    let directory = external.join("directory output");
    fs::create_dir(&directory).unwrap();
    let existing = directory.join("existing.txt");
    fs::write(&existing, "kept bytes").unwrap();
    let failed = run(&[
        "impact",
        "diff",
        "--root",
        root.to_str().unwrap(),
        "--json",
        "--output",
        directory.to_str().unwrap(),
    ]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&failed.stderr)
            .contains("[IO_ERROR] failed to write impact report")
    );
    assert_eq!(fs::read_to_string(&existing).unwrap(), "kept bytes");

    #[cfg(unix)]
    {
        let linked = workspace.join("redirect");
        std::os::unix::fs::symlink(&external, &linked).unwrap();
        let linked_absent = linked.join("absent.json");
        let external_linked = external.join("linked.json");
        let dangling = workspace.join("dangling.json");
        for destination in [&external_linked, &dangling] {
            std::os::unix::fs::symlink(external.join("absent.json"), destination).unwrap();
        }
        for destination in [&linked_absent, &external_linked, &dangling] {
            let refused = run(&[
                "impact",
                "diff",
                "--root",
                root.to_str().unwrap(),
                "--json",
                "--output",
                destination.to_str().unwrap(),
            ]);
            assert_eq!(refused.status.code(), Some(1), "{refused:?}");
            assert!(
                String::from_utf8_lossy(&refused.stderr)
                    .contains("refusing to write through an existing symlink")
            );
            assert!(!external.join("absent.json").exists());
        }
        let external_alias = temp_root.join("external user link");
        std::os::unix::fs::symlink(&external, &external_alias).unwrap();
        let through_external = external_alias.join("external.json");
        let ok = run(&[
            "impact",
            "diff",
            "--root",
            root.to_str().unwrap(),
            "--json",
            "--output",
            through_external.to_str().unwrap(),
        ]);
        assert!(ok.status.success(), "{ok:?}");
        assert_eq!(fs::read(external.join("external.json")).unwrap(), ok.stdout);
    }
}

fn compare_markdown_verification(temp_root: &Path, git_config: &Path, native_path: &OsString) {
    let repository = temp_root.join("markdown repository");
    let metadata = repository.join(".semctx");
    fs::create_dir_all(&metadata).unwrap();
    let mut policy: Value = serde_json::from_str(include_str!(
        "../../../../packages/core/src/config-defaults-v1.json"
    ))
    .unwrap();
    for rule in policy["blockingRules"].as_array_mut().unwrap() {
        if rule["when"] == "contradiction_unresolved" {
            rule["severity"] = serde_json::json!("block");
            rule["tier"] = serde_json::json!("strict");
        }
    }
    fs::write(metadata.join("config.json"), policy.to_string()).unwrap();
    fs::write(repository.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(repository.join("target.md"), "# Active rule\n").unwrap();
    let source = repository.join("source.md");
    let original = "---\ntype: adr\nstatus: deprecated\ncontradicts: [target.md]\n---\n# Rule\n";
    fs::write(&source, original).unwrap();
    let git_repo = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&repository)
            .env("GIT_CONFIG_GLOBAL", git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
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
    git_repo(&["init", "-q"]);
    git_repo(&["config", "core.autocrlf", "false"]);
    git_repo(&["add", ".gitignore", "source.md", "target.md"]);
    git_repo(&["commit", "-qm", "authored documentation"]);

    let bin_dir = native_bin_dir();
    let index_md_exe = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    let verify_only_dir = temp_root.join("verify-only-bin");
    fs::create_dir_all(&verify_only_dir).unwrap();
    let native_md_exe = verify_only_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    fs::copy(&index_md_exe, &native_md_exe).unwrap();
    let run_with = |exe: &Path, args: &[&str], path: &OsString, extra_env: &[(&str, &str)]| {
        let mut command = Command::new(exe);
        command
            .current_dir(&repository)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", path);
        for (k, v) in extra_env {
            command.env(k, v);
        }
        command.args(args).output().unwrap()
    };
    let run_in = |args: &[&str], path: &OsString, extra_env: &[(&str, &str)]| {
        run_with(&native_md_exe, args, path, extra_env)
    };
    let index_md = || {
        let out = run_with(
            &index_md_exe,
            &["index", "--root", repository.to_str().unwrap(), "--json"],
            native_path,
            &[],
        );
        assert!(out.status.success(), "{out:?}");
    };
    index_md();
    let clean_bytes = workspace_bytes(&metadata, &[]);
    for flags in [
        &["--json"][..],
        &[],
        &["--staged", "--json"],
        &["--base", "HEAD", "--json"],
    ] {
        let mut argv = vec!["impact", "diff", "--root", repository.to_str().unwrap()];
        argv.extend_from_slice(flags);
        let out = run_in(&argv, native_path, &[]);
        assert!(out.status.success(), "{flags:?} {out:?}");
        assert_eq!(workspace_bytes(&metadata, &[]), clean_bytes);
    }

    #[cfg(unix)]
    {
        let out_file = temp_root.join("markdown-impact.json");
        let ok = run_in(
            &[
                "impact",
                "diff",
                "--root",
                repository.to_str().unwrap(),
                "--json",
                "--output",
                out_file.to_str().unwrap(),
            ],
            native_path,
            &[],
        );
        assert!(ok.status.success(), "{ok:?}");
        let saved = fs::read(&out_file).unwrap();
        assert_eq!(saved, ok.stdout);
        fs::write(&source, original.replace("---\n", "---  \n")).unwrap();
        let refused = run_in(
            &[
                "impact",
                "diff",
                "--root",
                repository.to_str().unwrap(),
                "--json",
                "--output",
                out_file.to_str().unwrap(),
            ],
            native_path,
            &[],
        );
        assert_eq!(refused.status.code(), Some(2));
        assert!(refused.stdout.is_empty());
        assert_eq!(fs::read(&out_file).unwrap(), saved);
        assert_eq!(workspace_bytes(&metadata, &[]), clean_bytes);
        fs::write(&source, original).unwrap();
    }

    let verify_md = |extra: &[&str]| {
        let mut argv = vec![
            "verify",
            "diff",
            "--root",
            repository.to_str().unwrap(),
            "--json",
        ];
        argv.extend_from_slice(extra);
        run_in(&argv, native_path, &[])
    };
    fs::write(&source, original.replace("---\n", "---  \n")).unwrap();
    index_md();
    let v_out = verify_md(&[]);
    assert_eq!(v_out.status.code(), Some(3), "{v_out:?}");
    let v_report: Value = serde_json::from_slice(&v_out.stdout).unwrap();
    assert_eq!(v_report["findings"][0]["rule"], "contradiction_unresolved");

    for json_flag in [true, false] {
        let mut argv = vec![
            "inspect",
            "document",
            "Rule",
            "--root",
            repository.to_str().unwrap(),
        ];
        if json_flag {
            argv.push("--json");
        }
        let insp = run_in(&argv, native_path, &[]);
        assert!(insp.status.success(), "{insp:?}");
        if json_flag {
            let report: Value = serde_json::from_slice(&insp.stdout).unwrap();
            let statuses: Vec<_> = report["contradictions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["verificationStatus"].as_str().unwrap())
                .collect();
            assert_eq!(statuses, vec!["contradicted", "deprecated"]);
            assert!(
                report["relations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["kind"] == "contradicts")
            );
        }
    }
    let rec_refused = verify_md(&["--record"]);
    assert_eq!(rec_refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&rec_refused.stderr).contains("[INVALID_TASK_INPUT]"));

    fs::write(
        &source,
        original.replace("[target.md]", "[target.md#balance, target.md#audit]"),
    )
    .unwrap();
    index_md();
    let unresolved = verify_md(&[]);
    assert!(unresolved.status.success(), "{unresolved:?}");
    let unresolved_report: Value = serde_json::from_slice(&unresolved.stdout).unwrap();
    assert_eq!(
        unresolved_report["unknowns"],
        serde_json::json!([
            "Authored references name targets this repository does not contain: doc:source.md -(contradicts)-> doc:target.md#balance; doc:source.md -(contradicts)-> doc:target.md#audit."
        ])
    );

    let database = metadata.join("semctx.db");
    let live = fs::read(&database).unwrap();
    {
        let db = Connection::open(&database).unwrap();
        let key = "plane_a_unresolved_reference_index_v1";
        let prior: String = db
            .query_row("SELECT value FROM meta WHERE key = ?", [key], |r| r.get(0))
            .unwrap();
        let mut val: Value = serde_json::from_str(&prior).unwrap();
        let empty_digest = format!("sha256:{:x}", Sha256::digest(b"[]"));
        val["indexHash"] = Value::String(empty_digest);
        val["references"] = Value::Array(Vec::new());
        db.execute(
            "UPDATE meta SET value = ? WHERE key = ?",
            [val.to_string(), key.to_owned()],
        )
        .unwrap();
    }
    let corrupted = verify_md(&[]);
    assert_eq!(corrupted.status.code(), Some(3));
    let corrupted_report: Value = serde_json::from_slice(&corrupted.stdout).unwrap();
    assert_eq!(corrupted_report["verdict"], "BLOCK");
    assert!(
        corrupted_report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| {
                f["rule"] == "index_binding_stale"
                    && f["message"]
                        .as_str()
                        .unwrap()
                        .contains("UNRESOLVED_REFERENCE_HASH_MISMATCH")
            })
    );
    fs::write(&database, live).unwrap();

    fs::write(repository.join("target.md"), "# Changed target\n").unwrap();
    let dirty_refused = verify_md(&[]);
    assert_eq!(dirty_refused.status.code(), Some(1));
    assert!(!metadata.join("verification-state.json").exists());

    #[cfg(unix)]
    {
        let config_path = metadata.join("config.json");
        let strict = temp_root.join("strict-markdown.json");
        fs::write(&strict, fs::read(&config_path).unwrap()).unwrap();
        for rule in policy["blockingRules"].as_array_mut().unwrap() {
            if rule["when"] == "contradiction_unresolved" {
                rule["severity"] = serde_json::json!("warn");
            }
        }
        fs::write(&config_path, policy.to_string()).unwrap();
        fs::write(&source, original.replace("---\n", "---  \n")).unwrap();
        fs::write(repository.join("target.md"), "# Active rule\n").unwrap();
        index_md();
        let warn_out = verify_md(&[]);
        assert!(warn_out.status.success(), "{warn_out:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&warn_out.stdout).unwrap()["verdict"],
            "WARN"
        );

        let shim = temp_root.join("markdown-git");
        let counter = temp_root.join("markdown-git-count");
        fs::create_dir(&shim).unwrap();
        let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|p| p.join("git"))
            .find(|p| p.is_file())
            .unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::write(
            shim.join("git"),
            r#"#!/bin/sh
set -eu
for arg in "$@"; do
  if [ "$arg" = refs/replace/ ]; then
    count=0
    if [ -f "$SEMCTX_COUNTER" ]; then read -r count < "$SEMCTX_COUNTER"; fi
    count=$((count + 1))
    printf '%s\n' "$count" > "$SEMCTX_COUNTER"
    if [ "$count" = "$SEMCTX_MUTATE_AT" ]; then
      cp "$SEMCTX_STRICT" "$SEMCTX_CONFIGURATION"
    fi
  fi
done
exec "$SEMCTX_FIXTURE_GIT" "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(shim.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
        let inst_path = std::env::join_paths(
            std::iter::once(shim.clone()).chain(std::env::split_paths(native_path)),
        )
        .unwrap();
        let probe = run_in(
            &[
                "verify",
                "diff",
                "--root",
                repository.to_str().unwrap(),
                "--json",
            ],
            &inst_path,
            &[
                ("SEMCTX_COUNTER", counter.to_str().unwrap()),
                ("SEMCTX_STRICT", strict.to_str().unwrap()),
                ("SEMCTX_CONFIGURATION", config_path.to_str().unwrap()),
                ("SEMCTX_FIXTURE_GIT", real_git.to_str().unwrap()),
                ("SEMCTX_MUTATE_AT", ""),
            ],
        );
        assert_eq!(probe.stdout, warn_out.stdout);
        let final_probe = fs::read_to_string(&counter).unwrap().trim().to_owned();
        assert!(final_probe.parse::<usize>().unwrap() > 0);
        fs::remove_file(&counter).unwrap();
        let index_bytes = fs::read(&database).unwrap();
        let changed = run_in(
            &[
                "verify",
                "diff",
                "--root",
                repository.to_str().unwrap(),
                "--json",
            ],
            &inst_path,
            &[
                ("SEMCTX_COUNTER", counter.to_str().unwrap()),
                ("SEMCTX_STRICT", strict.to_str().unwrap()),
                ("SEMCTX_CONFIGURATION", config_path.to_str().unwrap()),
                ("SEMCTX_FIXTURE_GIT", real_git.to_str().unwrap()),
                ("SEMCTX_MUTATE_AT", &final_probe),
            ],
        );
        assert_eq!(changed.status.code(), Some(1));
        assert_eq!(fs::read(&config_path).unwrap(), fs::read(&strict).unwrap());
        assert_eq!(fs::read(&database).unwrap(), index_bytes);
        assert!(!metadata.join("verification-state.json").exists());
    }
}
