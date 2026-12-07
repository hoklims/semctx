#![cfg(all(unix, feature = "native-only"))]

use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[test]
fn support_preview_and_new_output_preserve_the_privacy_projection_and_repository() {
    let scratch = tempfile::tempdir().unwrap();
    let scratch = scratch.path().canonicalize().unwrap();
    let root = scratch.join("sensitive fixture path");
    let git_only = scratch.join("git-only");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&git_only).unwrap();
    let reference = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/cli/src/index.ts");
    let discovered = Command::new("bun")
        .args([
            "-p",
            "JSON.stringify([Bun.version, process.execPath, Bun.which('git')])",
        ])
        .output()
        .unwrap();
    assert!(discovered.status.success(), "{discovered:?}");
    let [version, bun, git]: [String; 3] = serde_json::from_slice(&discovered.stdout).unwrap();
    assert_eq!(version, "1.4.3");
    std::os::unix::fs::symlink(fs::canonicalize(&git).unwrap(), git_only.join("git")).unwrap();

    let git_config = scratch.join("empty.gitconfig");
    fs::write(&git_config, "").unwrap();
    let run = |program: &mut Command, args: &[&str]| {
        program
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .env_remove("FORCE_COLOR")
            .env("BUN_RUNTIME_TRANSPILER_CACHE_PATH", "0")
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap()
    };
    let bun_cli = |args: &[&str]| run(Command::new(&bun).arg(&reference), args);
    let native_cli = |args: &[&str]| {
        run(
            Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", &git_only),
            args,
        )
    };
    let git_command = |args: &[&str]| {
        let output = run(
            Command::new(&git).args(["-c", "maintenance.auto=false"]),
            args,
        );
        assert!(output.status.success(), "{output:?}");
    };
    let observe = |args: &[&str], workspace: Value, index: Value| {
        let saved = snapshot(&root);
        let reference = bun_cli(args);
        assert!(reference.status.success(), "{reference:?}");
        assert!(reference.stderr.is_empty(), "{reference:?}");
        assert_eq!(snapshot(&root), saved);
        let before = OffsetDateTime::now_utc();
        let candidate = native_cli(args);
        let after = OffsetDateTime::now_utc();
        assert!(candidate.status.success(), "{candidate:?}");
        assert!(candidate.stderr.is_empty(), "{candidate:?}");
        assert_eq!(snapshot(&root), saved);
        let expected: Value = serde_json::from_slice(&reference.stdout).unwrap();
        let mut actual: Value = serde_json::from_slice(&candidate.stdout).unwrap();
        assert_eq!(expected["schemaVersion"], 1);
        assert_eq!(expected["bunVersion"], "1.4.3");
        assert_eq!(actual["schemaVersion"], 2);
        assert_eq!(actual["runtime"], "native");
        assert!(actual.get("bunVersion").is_none());
        assert_eq!(actual["semctxVersion"], env!("SEMCTX_CLI_VERSION"));
        assert_eq!(actual["workspace"], workspace);
        assert_eq!(actual["index"], index);
        let observed =
            OffsetDateTime::parse(actual["observedAt"].as_str().unwrap(), &Rfc3339).unwrap();
        assert!(observed >= before - time::Duration::milliseconds(1) && observed <= after);
        actual["observedAt"] = expected["observedAt"].clone();
        let expected = reference.stdout.strip_suffix(b"\n").unwrap();
        let expected = String::from_utf8_lossy(expected)
            .replace("\"schemaVersion\": 1", "\"schemaVersion\": 2")
            .replace("\"bunVersion\": \"1.4.3\"", "\"runtime\": \"native\"");
        assert_eq!(format!("{actual:#}"), expected);
        std::str::from_utf8(&candidate.stdout).unwrap().to_owned()
    };
    let section = |status: &str, reasons: &[&str]| json!({"status":status,"reasons":reasons});
    let absent = section("unknown", &["INDEX_ABSENT"]);
    let healthy = section("healthy", &[]);
    observe(
        &["support"],
        section("unknown", &["WORKSPACE_NOT_INITIALIZED"]),
        absent.clone(),
    );
    assert!(bun_cli(&["init"]).status.success());
    let config_file = root.join(".semctx/config.json");
    let config = fs::read(&config_file).unwrap();
    observe(&["support"], healthy.clone(), absent.clone());
    let invalid = section("blocked", &["CONFIG_INVALID"]);
    for invalid_config in [
        &b"SYNTHETIC PRIVATE INPUT"[..],
        &b"{}"[..],
        &br#"{"version":"1"}"#[..],
        &br#"{"version":3}"#[..],
    ] {
        fs::write(&config_file, invalid_config).unwrap();
        observe(&["support"], invalid.clone(), absent.clone());
    }
    let raw = std::str::from_utf8(&config).unwrap().trim_end();
    for extensions in [
        r#""unknownExtension":1e400"#,
        r#""unknownExtension":{"nested":[{"value":1e400}]}"#,
        r#""unknownExtension":[-1e400,"the string \"1e400\""]"#,
        r#""unknownExtension":0, "\u0075nknownExtension":-1e400"#,
    ] {
        let extension = format!(r#"{}, {extensions}}}"#, raw.strip_suffix('}').unwrap());
        fs::write(&config_file, extension).unwrap();
        observe(&["support"], healthy.clone(), absent.clone());
    }
    let invalid_extension = format!(
        r#"{}, "\u0069nclude":[1e400], "unknownExtension":{{"value":1e400}}}}"#,
        raw.strip_suffix('}').unwrap()
    );
    fs::write(&config_file, invalid_extension).unwrap();
    let before = snapshot(&root);
    let native_invalid = native_cli(&["support"]);
    if native_invalid.status.success() {
        let report: Value = serde_json::from_slice(&native_invalid.stdout).unwrap();
        assert_eq!(report["workspace"], invalid);
    }
    assert_eq!(snapshot(&root), before);
    let semantic = r#""semantic":{"enabled":true,"criticalInvariantTags":[],"openUnknownSeverity":"warn","supersededDecisionSeverity":"warn","requireProofForActiveChange":false"#;
    let semantic_config = format!(
        r#"{}, {semantic}, "extension":{{"limit":1e400}}}}}}"#,
        raw.strip_suffix('}').unwrap()
    );
    fs::write(&config_file, &semantic_config).unwrap();
    observe(&["support"], healthy.clone(), absent.clone());
    fs::write(
        &config_file,
        semantic_config.replace(r#""enabled":true"#, r#""enabled":1e400"#),
    )
    .unwrap();
    observe(&["support"], invalid, absent.clone());
    fs::write(&config_file, config).unwrap();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root.join("schema.sql"),
        "-- @semctx-table account\nCREATE TABLE account (id integer);\n",
    )
    .unwrap();
    git_command(&["init", "-q"]);
    git_command(&["add", "-f", ".gitignore", "schema.sql"]);
    git_command(&[
        "-c",
        "user.name=PRIVATE NAME",
        "-c",
        "user.email=private@example.test",
        "commit",
        "-qm",
        "fixture",
    ]);
    assert!(bun_cli(&["index", "--record", "--json"]).status.success());
    let report = observe(
        &["support"],
        healthy,
        section("degraded", &["INDEX_COVERAGE_PARTIAL"]),
    );
    for private in [
        root.to_str().unwrap(),
        "PRIVATE NAME",
        "private@example.test",
        "SYNTHETIC PRIVATE INPUT",
        "account",
    ] {
        assert!(!report.contains(private));
    }

    let report_file = scratch.join("report.json");
    let report_path = report_file.to_str().unwrap();
    let before = snapshot(&root);
    let request = ["support", "--output", report_path];
    let shell = ["-c", r#"umask 002; exec "$@""#, "sh"];
    let saved = run(
        Command::new("/bin/sh")
            .args(shell)
            .arg(env!("CARGO_BIN_EXE_semctx"))
            .env("PATH", &git_only),
        &request,
    );
    let reference_output = scratch.join("reference report.json");
    let reference_saved = run(
        Command::new("/bin/sh")
            .args(shell)
            .arg(&bun)
            .arg(&reference),
        &["support", "--output", reference_output.to_str().unwrap()],
    );
    assert!(reference_saved.status.success(), "{reference_saved:?}");
    assert_eq!(
        fs::metadata(reference_output).unwrap().permissions().mode() & 0o777,
        0o664
    );
    assert_eq!(
        fs::metadata(&report_file).unwrap().permissions().mode() & 0o777,
        0o664
    );
    assert!(saved.status.success(), "{saved:?}");
    assert_eq!(saved.stdout, fs::read(&report_file).unwrap());
    assert_eq!(snapshot(&root), before);

    let dangling = scratch.join("dangling.json");
    let missing = scratch.join("not-created.json");
    std::os::unix::fs::symlink(&missing, &dangling).unwrap();
    let output_parent = scratch.join("output parent");
    let linked_parent = scratch.join("linked parent");
    fs::create_dir(&output_parent).unwrap();
    std::os::unix::fs::symlink(&output_parent, &linked_parent).unwrap();
    let linked_output = linked_parent.join("refused.json");
    let missing_parent = scratch.join("absent parent").join("refused.json");
    for args in [
        &["support", "--output"][..],
        &["support", "--output", report_path],
        &["support", "--output", dangling.to_str().unwrap()],
        &["support", "--output", linked_output.to_str().unwrap()],
        &["support", "--output", missing_parent.to_str().unwrap()],
    ] {
        let baseline = snapshot(&scratch);
        let expected = bun_cli(args);
        let actual = native_cli(args);
        assert_eq!(expected.status.code(), Some(1), "{expected:?}");
        assert_eq!(actual.status.code(), Some(1), "{actual:?}");
        assert_eq!(expected.stdout, actual.stdout);
        assert_eq!(expected.stderr, actual.stderr);
        assert_eq!(snapshot(&scratch), baseline);
    }
    git_command(&[
        "-c",
        "user.name=PRIVATE NAME",
        "-c",
        "user.email=private@example.test",
        "commit",
        "-qm",
        "advance HEAD",
        "--allow-empty",
    ]);
    observe(
        &["support"],
        section("healthy", &[]),
        section(
            "blocked",
            &["FRESHNESS_STALE", "INDEX_COVERAGE_INSUFFICIENT"],
        ),
    );
    let database = root.join(".semctx/semctx.db");
    fs::remove_file(&database).unwrap();
    let unrelated = run(
        &mut Command::new(&bun),
        &[
            "-e",
            r#"import {Database} from "bun:sqlite"; const db = new Database(process.argv[1]); db.run("CREATE TABLE unrelated(note TEXT)"); db.run("INSERT INTO unrelated VALUES ('SECRET TABLE CONTENT')"); db.close();"#,
            database.to_str().unwrap(),
        ],
    );
    assert!(unrelated.status.success(), "{unrelated:?}");
    let unavailable = section("unknown", &["HEALTH_CHECK_UNAVAILABLE"]);
    observe(&["support"], section("healthy", &[]), unavailable.clone());
    fs::write(database, b"PRIVATE DATABASE DAMAGE").unwrap();
    observe(
        &["support"],
        section("healthy", &[]),
        section("unknown", &["HEALTH_CHECK_UNAVAILABLE"]),
    );
}

fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    files.sort();
    files
        .into_iter()
        .flat_map(|path| {
            let kind = fs::symlink_metadata(&path)
                .unwrap_or_else(|error| panic!("metadata {}: {error}", path.display()))
                .file_type();
            let display = path.display().to_string();
            if kind.is_symlink() {
                vec![(
                    display,
                    fs::read_link(path)
                        .unwrap()
                        .as_os_str()
                        .as_encoded_bytes()
                        .to_vec(),
                )]
            } else if kind.is_dir() {
                let mut entries = vec![(display, Vec::new())];
                entries.extend(snapshot(&path));
                entries
            } else {
                vec![(display, fs::read(path).unwrap())]
            }
        })
        .collect()
}
