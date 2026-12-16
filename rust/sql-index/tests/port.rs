use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Deserialize)]
struct Input {
    name: String,
    #[serde(default)]
    files: BTreeMap<String, String>,
    #[serde(default)]
    remove: Vec<String>,
}

fn fixture_stream(input: &Input, extension: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{}.{extension}", input.name));
    match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("cannot read {} {extension}: {error}", input.name),
    }
}

#[test]
fn replays_recorded_legacy_sql_facts() -> Result<(), Box<dyn std::error::Error>> {
    for case in include_str!("fixtures/inputs.jsonl").lines() {
        let input: Input = serde_json::from_str(case)?;
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().join("fixture");
        let migrations = root.join("migrations");
        fs::create_dir_all(&migrations)?;
        fs::write(
            migrations.join("001.sql"),
            include_bytes!("fixtures/001.sql"),
        )?;
        for (path, contents) in &input.files {
            let path = temporary.path().join(path);
            fs::create_dir_all(path.parent().expect("fixture file has parent"))?;
            fs::write(path, contents)?;
        }
        for path in &input.remove {
            fs::remove_file(temporary.path().join(path))?;
        }
        let result = Command::new(env!("CARGO_BIN_EXE_semctx-sql-index"))
            .arg("facts")
            .arg(&root)
            .output()?;
        let expected = if input.name == "invariant-identity-conflict" {
            1
        } else {
            0
        };
        assert_eq!(result.status.code(), Some(expected), "{}", input.name);
        assert_eq!(
            result.stdout,
            fixture_stream(&input, "stdout"),
            "{}",
            input.name
        );
        assert_eq!(
            result.stderr,
            fixture_stream(&input, "stderr"),
            "{}",
            input.name
        );
    }
    Ok(())
}

fn sql_fixture() -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    for (args, failure) in [
        (&["init", "-q"][..], "git init"),
        (&["config", "core.autocrlf", "false"][..], "git config"),
    ] {
        let out = Command::new("git").current_dir(root).args(args).output()?;
        assert!(out.status.success(), "{failure}");
    }
    fs::write(root.join(".gitignore"), ".semctx/\n")?;
    fs::create_dir_all(root.join("migrations"))?;
    fs::write(
        root.join("migrations/001.sql"),
        "CREATE TABLE account (id integer);\n",
    )?;
    for args in [
        &["add", "-f", ".gitignore", "migrations/001.sql"][..],
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "sql fixture",
        ][..],
    ] {
        let out = Command::new("git").current_dir(root).args(args).output()?;
        assert!(out.status.success(), "git fixture failed: {args:?}");
    }
    fs::create_dir_all(root.join(".semctx"))?;
    fs::write(
        root.join(".semctx/config.json"),
        include_str!("../../../packages/core/src/config-defaults-v1.json"),
    )?;
    Ok(temp)
}

#[test]
fn restored_lf_migration_survives_git_conversion_warning() -> Result<(), Box<dyn std::error::Error>>
{
    let temp = sql_fixture()?;
    let root = temp.path();
    for (name, value) in [("core.autocrlf", "true"), ("core.safecrlf", "warn")] {
        let out = Command::new("git")
            .current_dir(root)
            .args(["config", name, value])
            .output()?;
        assert!(out.status.success(), "git config {name}");
    }
    let path = root.join("migrations/001.sql");
    let original = fs::read(&path)?;
    let initial = semctx_sql_index::capture(root)?;
    let index = root.join(".git/index");
    let before = fs::read(&index)?;
    fs::write(&path, "CREATE TABLE changed (id text);\n")?;
    assert!(semctx_sql_index::capture(root).is_err());
    fs::write(&path, &original)?;
    // Keep the Git stat cache stale, even on a coarse filesystem. No intervening
    // Git command may refresh it before the production reader sees the warning.
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800))?;
    let diff = semctx_git_observation::git_object_output(
        root,
        &[
            "-c",
            "diff.autoRefreshIndex=false",
            "--no-optional-locks",
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "HEAD",
            "--",
            ".",
        ],
        4096,
    )?;
    assert!(diff.status.success() && diff.stdout.is_empty());
    assert!(String::from_utf8_lossy(&diff.stderr).contains("LF will be replaced by CRLF"));
    let restored = semctx_sql_index::capture(root).expect("restored migration is clean");
    assert_eq!(restored, initial);
    assert_eq!(fs::read(&index)?, before);
    assert_eq!(fs::read(&path)?, original);
    Ok(())
}

#[test]
fn rust_written_sql_index_roundtrips_generation_and_facts() -> Result<(), Box<dyn std::error::Error>>
{
    let temp = sql_fixture()?;
    let root = temp.path();
    let captured = semctx_sql_index::capture(root)?;
    let prepared =
        semctx_sql_index::prepare_index(root, &captured, "2026-01-02T03:04:05.678Z", "fixture")?;
    let mut snapshot = prepared.rows.clone();
    snapshot["metadata"] = serde_json::json!(prepared.metadata);
    let snapshot: semctx_index_write::IndexSnapshot = serde_json::from_value(snapshot)?;
    let database = root.join(".semctx/semctx.db");
    semctx_index_write::write_initial_index(&database, &snapshot)?;

    let generation = semctx_index_write::capture_index_generation(&database)?;
    assert_eq!(
        generation.metadata().get("control_index_snapshot_v1"),
        prepared.metadata.get("control_index_snapshot_v1")
    );
    let rows = generation.raw_repository_rows()?;
    assert!(
        rows.nodes
            .iter()
            .any(|node| node.get("id").and_then(serde_json::Value::as_str)
                == Some("mig:migrations/001.sql"))
    );
    assert!(rows.claims.is_empty());

    // The diagnostic can read an edited migration without preparing another
    // index, but only for the same configuration and the entire SQL inventory.
    let before = fs::read(&database)?;
    let paths = ["migrations/001.sql".to_string()];
    let config = &captured["config"];
    let root = Path::new(config["repositoryRoot"].as_str().ok_or("missing root")?);
    let observe = || semctx_sql_index::observe_sql_v1_input_hash(root, config, &paths);
    let initial = observe()?;
    assert_eq!(initial, prepared.seal["analysisInputHash"]);
    fs::write(
        root.join("migrations/001.sql"),
        "CREATE TABLE account (id text);\n",
    )?;
    let edited = observe()?;
    assert_ne!(edited, initial);
    assert_eq!(
        edited,
        semctx_sql_index::analysis_input_hash(&semctx_sql_index::capture(root)?)?
    );
    // Staging changes the Git evidence. Reading the source still works, but
    // the ordinary publication path keeps its original refusal.
    let stage = Command::new("git")
        .current_dir(root)
        .args(["add", "--", "migrations/001.sql"])
        .output()?;
    assert!(stage.status.success());
    assert!(semctx_sql_index::capture(root).is_err());
    assert_eq!(observe()?, edited);
    assert!(
        semctx_sql_index::observe_sql_v1_input_hash(root, config, &["other.sql".into()]).is_err()
    );
    for extra in ["migrations/002.sql", "extra.ts", "README.md"] {
        fs::write(root.join(extra), "extra\n")?;
        assert!(observe().is_err(), "accepted additional source {extra}");
        fs::remove_file(root.join(extra))?;
    }
    assert_eq!(observe()?, edited);
    fs::write(root.join(".semctx/config.json"), "{}")?;
    assert!(observe().is_err());
    assert_eq!(fs::read(&database)?, before);
    Ok(())
}
