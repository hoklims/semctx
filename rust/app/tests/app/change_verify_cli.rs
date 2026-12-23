#![cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-change-verify-preview"))
))]

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

#[cfg(windows)]
fn short_path(path: &Path) -> Option<std::path::PathBuf> {
    use std::{
        ffi::OsString,
        os::windows::ffi::{OsStrExt, OsStringExt},
    };
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut buffer = vec![0_u16; 32_768];
    let capacity = buffer.len() as u32;
    let length = unsafe { GetShortPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), capacity) };
    (length != 0 && length < capacity)
        .then(|| OsString::from_wide(&buffer[..length as usize]).into())
}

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

#[test]
fn change_verify_reports_status_and_blocks_without_bun_or_unintended_writes() {
    let temporary = tempfile::tempdir().unwrap();
    let repo_dir = temporary.path().join("repo");
    fs::create_dir(&repo_dir).unwrap();
    let root = repo_dir.as_path();
    let git_config = tempfile::NamedTempFile::new().unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", git_config.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&[
        "config",
        "core.excludesFile",
        git_config.path().to_str().unwrap(),
    ]);
    git(&["config", "user.email", "fixture@example.test"]);
    git(&["config", "user.name", "Fixture"]);
    let git_client = if cfg!(windows) { "git.exe" } else { "git" };
    let git_executable = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|path| path.join(git_client))
        .find(|path| path.is_file())
        .unwrap();
    let bin_dir = native_bin_dir();
    let native_exe = bin_dir.join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
    #[cfg(unix)]
    let git_only_directory = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let git_only = {
        std::os::unix::fs::symlink(
            git_executable.canonicalize().unwrap(),
            git_only_directory.path().join("git"),
        )
        .unwrap();
        std::env::join_paths([bin_dir, git_only_directory.path()]).unwrap()
    };
    #[cfg(windows)]
    let git_only = {
        let directory = git_executable.parent().unwrap();
        for entry in ["bun.exe", "bun.cmd", "bun.bat"] {
            assert!(!directory.join(entry).exists());
        }
        std::env::join_paths([bin_dir, directory]).unwrap()
    };
    let run = |command: &mut Command, args: &[&str]| {
        command
            .current_dir(root)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", git_config.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap()
    };
    let run_native = |args: &[&str]| run(Command::new(&native_exe).env("PATH", &git_only), args);
    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(
        root.join("migrations/001.sql"),
        "CREATE TABLE account (id INTEGER PRIMARY KEY);\n",
    )
    .unwrap();
    let output = run_native(&["init", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let workspace = root.join(".semctx");
    let change = "change change.account\n  statement: Confirm the accounting change\n  status: active\n  requires_evidence: evidence.account\n";
    fs::create_dir_all(workspace.join("semantic/changes")).unwrap();
    fs::create_dir_all(workspace.join("working")).unwrap();
    fs::write(
        workspace.join("semantic/changes/change.account.sem"),
        change,
    )
    .unwrap();
    fs::write(
        workspace.join("semantic/evidence.sem"),
        "evidence evidence.account\n  statement: Query is reviewed\n  status: proposed\n",
    )
    .unwrap();
    fs::write(workspace.join("working/active-change.sem"), change).unwrap();
    git(&["add", "-f", ".semctx/semantic", "migrations/001.sql"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "authored change with pending evidence"]);
    let output = run_native(&["index", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert!(workspace.join("semctx.db").is_file());

    let state = || {
        [
            "config.json",
            "semctx.db",
            "semctx.db-wal",
            "semctx.db-shm",
            "semctx.db-journal",
            "verification-state.json",
            "working/active-change.sem",
            "semantic/evidence.sem",
            "semantic/changes/change.account.sem",
            "../.git/index",
            "../.git/HEAD",
        ]
        .map(|p| fs::read(workspace.join(p)).ok())
    };
    let check = |verb: &str, args: &[&str], code: i32| {
        let before = state();
        let mut argv = vec!["change", verb];
        argv.extend(args);
        let actual = run_native(&argv);
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        if code == 1 || (code == 3 && !args.contains(&"--json")) {
            assert!(!actual.stderr.is_empty(), "{args:?}");
        } else {
            assert!(actual.stderr.is_empty(), "{args:?} {actual:?}");
        }
        assert_eq!(state(), before);
        actual.stdout
    };
    let report: Value =
        serde_json::from_slice(&check("verify", &["Account", "--json"], 0)).unwrap();
    assert_eq!(report["verdict"], "PARTIAL");
    assert_eq!(report["underlying"]["verdict"], "PASS");
    check(
        "verify",
        &["Account", "--json", "--root", root.to_str().unwrap()],
        0,
    );
    #[cfg(windows)]
    if let Some(alias) = short_path(root)
        && alias != root
    {
        assert_eq!(alias.canonicalize().unwrap(), root.canonicalize().unwrap());
        check(
            "verify",
            &["Account", "--json", "--root", alias.to_str().unwrap()],
            0,
        );
    }

    check("verify", &["missing", "--json"], 1);
    check("verify", &["goal.account", "--json"], 1);
    check("verify", &["--json"], 1);
    if cfg!(unix) {
        check("verify", &["change.account", "--fail-on", "partial"], 3);
        check("verify", &[], 1);
        check("close", &["Account", "--json"], 1);
        check("close", &["Account"], 1);
        check("close", &["missing", "--json"], 1);
        check("close", &["goal.account", "--json"], 1);
        check("close", &["--json"], 1);
    }

    let preview_refusal = |arguments: &[&str]| {
        let before = state();
        let actual = run_native(arguments);
        assert_eq!(actual.status.code(), Some(2), "{actual:?}");
        assert!(actual.stdout.is_empty());
        assert_eq!(
            actual.stderr,
            b"semctx: command or repository outside native preview scope\n"
        );
        assert_eq!(state(), before);
    };
    preview_refusal(&[
        "change",
        "verify",
        "change.account",
        "--base",
        "HEAD",
        "--json",
    ]);
    #[cfg(windows)]
    {
        let links = tempfile::tempdir().unwrap();
        let junction = |target: &Path, link: &Path| {
            let output = Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        let direct = links.path().join("direct");
        let ancestor = links.path().join("ancestor");
        junction(root, &direct);
        junction(root.parent().unwrap(), &ancestor);
        let through_ancestor = ancestor.join(root.file_name().unwrap());
        for alias in [&direct, &through_ancestor] {
            assert_eq!(alias.canonicalize().unwrap(), root.canonicalize().unwrap());
            preview_refusal(&[
                "change",
                "verify",
                "change.account",
                "--json",
                "--root",
                alias.to_str().unwrap(),
            ]);
        }
        fs::remove_dir(direct).unwrap();
        fs::remove_dir(ancestor).unwrap();
    }
    #[cfg(all(windows, feature = "windows-mcp-change-close-proof"))]
    {
        let output = run_native(&["index", "--record", "--json"]);
        assert!(output.status.success(), "{output:?}");
        check("close", &["change.account", "--json"], 1);
        check("close", &["missing", "--json"], 1);
        fs::remove_file(workspace.join("verification-state.json")).unwrap();
    }
    #[cfg(unix)]
    {
        use rusqlite::Connection;
        use serde_json::json;

        let baseline = workspace.join("verification-state.json");
        let output = run_native(&["index", "--record", "--json"]);
        assert!(output.status.success(), "{output:?}");
        let recorded = fs::read(&baseline).unwrap();
        let original: Value = serde_json::from_slice(&recorded).unwrap();
        assert_eq!(original["version"], 3);
        assert_eq!(original["verdict"], "PASS");
        let report: Value =
            serde_json::from_slice(&check("verify", &["change.account", "--json"], 0)).unwrap();
        assert_eq!(report["verdict"], "PARTIAL");
        assert_eq!(report["underlying"]["verdict"], "PASS");
        check("close", &["change.account", "--json"], 1);
        preview_refusal(&["change", "verify", "change.account"]);

        let witness = ["change", "verify", "change.account", "--json"];
        for key in [
            "indexStateHash",
            "analyzedSourceHash",
            "repositoryStateHash",
            "recordedAt",
            "verdict",
        ] {
            let mut forged = original.clone();
            forged[key] = if key == "verdict" {
                json!("WARN")
            } else if key == "recordedAt" {
                json!("2000-01-01T00:00:00.000Z")
            } else {
                json!(format!("sha256:{}", "0".repeat(64)))
            };
            let mut raw = serde_json::to_string_pretty(&forged).unwrap();
            raw.push('\n');
            fs::write(&baseline, raw).unwrap();
            preview_refusal(&witness);
        }
        fs::write(&baseline, &recorded).unwrap();
        let wal = workspace.join("semctx.db-wal");
        fs::write(&wal, b"fixture reader refusal").unwrap();
        check("verify", &["change.account", "--json"], 1);
        check("verify", &["change.account", "--json", "--root", "."], 1);
        fs::write(&baseline, b"malformed v3").unwrap();
        check("verify", &["change.account", "--json"], 1);
        fs::write(&baseline, &recorded).unwrap();
        fs::remove_file(&wal).unwrap();
        let shm = workspace.join("semctx.db-shm");
        fs::write(&shm, []).unwrap();
        check("verify", &["change.account", "--json"], 1);
        fs::remove_file(&shm).unwrap();
        {
            let connection = Connection::open(workspace.join("semctx.db")).unwrap();
            connection
                .execute_batch(
                    "PRAGMA journal_mode=WAL; BEGIN IMMEDIATE; CREATE TABLE held_fixture (x TEXT);",
                )
                .unwrap();
            assert!(wal.exists() && shm.exists());
            check("verify", &["change.account", "--json"], 1);
            connection
                .execute_batch("ROLLBACK; PRAGMA journal_mode=DELETE;")
                .unwrap();
        }
        let rebuilt = run_native(&["index", "--record", "--json"]);
        assert!(rebuilt.status.success(), "{rebuilt:?}");
        let recorded = fs::read(&baseline).unwrap();
        let journal = workspace.join("semctx.db-journal");
        fs::write(&journal, []).unwrap();
        preview_refusal(&witness);
        fs::remove_file(journal).unwrap();

        git(&[
            "commit",
            "--allow-empty",
            "-qm",
            "move head beyond recorded evidence",
        ]);
        let rebuilt = run_native(&["index", "--json"]);
        assert!(rebuilt.status.success(), "{rebuilt:?}");
        assert_eq!(fs::read(&baseline).unwrap(), recorded);
        preview_refusal(&witness);
        fs::remove_file(&baseline).unwrap();
    }
    for blocked in ["verification-state.json", "semctx.db-wal"] {
        let file = workspace.join(blocked);
        assert!(!file.exists());
        fs::write(&file, b"fixture reader refusal").unwrap();
        if cfg!(unix) && blocked == "semctx.db-wal" {
            check("verify", &["change.account", "--json"], 1);
        } else {
            preview_refusal(&["change", "verify", "change.account", "--json"]);
        }
        fs::remove_file(file).unwrap();
    }

    fs::write(
        workspace.join("semantic/evidence.sem"),
        "evidence evidence.account\n  statement: Query is reviewed\n  status: tested\n",
    )
    .unwrap();
    git(&["add", "-f", ".semctx/semantic/evidence.sem"]);
    git(&["commit", "-qm", "record tested evidence"]);
    let output = run_native(&["index", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let report: Value =
        serde_json::from_slice(&check("verify", &["change.account", "--json"], 0)).unwrap();
    assert_eq!(report["verdict"], "VERIFIED");
    if cfg!(unix) {
        check(
            "verify",
            &["change.account", "--format=json", "--fail-on=partial"],
            0,
        );
        check("verify", &["change.account"], 0);
    }
    #[cfg(all(windows, not(feature = "windows-mcp-change-close-proof")))]
    preview_refusal(&["change", "close", "change.account", "--json"]);
    preview_refusal(&[
        "change",
        "close",
        "change.account",
        "--json",
        "--superseded",
    ]);
    #[cfg(all(windows, feature = "windows-mcp-change-close-proof"))]
    {
        let argv = ["change", "close", "change.account", "--json"];
        preview_refusal(&["change", "close", "change.account"]);
        preview_refusal(&[
            "change",
            "close",
            "change.account",
            "--json",
            "--base",
            "HEAD",
        ]);
        let output = run_native(&["index", "--record", "--json"]);
        assert!(output.status.success(), "{output:?}");
        let baseline = workspace.join("verification-state.json");
        let recorded = fs::read(&baseline).unwrap();
        fs::remove_file(&baseline).unwrap();
        preview_refusal(&argv);
        fs::write(&baseline, recorded).unwrap();
        let wal = workspace.join("semctx.db-wal");
        fs::write(&wal, b"fixture reader refusal").unwrap();
        preview_refusal(&argv);
        fs::remove_file(wal).unwrap();

        let source = workspace.join("semantic/changes/change.account.sem");
        let pointer = workspace.join("working/active-change.sem");
        let before = state();
        let closed = run_native(&argv);
        assert!(closed.status.success(), "{closed:?}");
        assert!(closed.stderr.is_empty());
        let after = state();
        assert_eq!(&after[..6], &before[..6]);
        assert_eq!(after[7], before[7]);
        assert_eq!(&after[9..], &before[9..]);
        assert!(!pointer.exists());
        assert_eq!(
            closed.stdout,
            b"{\n  \"closed\": \"change.account\",\n  \"lifecycle\": \"verified\"\n}\n"
        );
        assert_eq!(
            fs::read(&source).unwrap(),
            b"change change.account\n  statement: Confirm the accounting change\n  status: verified\n  provenance: author\n  requires_evidence: evidence.account\n"
        );
        preview_refusal(&argv);
        fs::remove_file(baseline).unwrap();
    }
    #[cfg(unix)]
    {
        let output = run_native(&["index", "--record", "--json"]);
        assert!(output.status.success(), "{output:?}");
        let report: Value =
            serde_json::from_slice(&check("verify", &["change.account", "--json"], 0)).unwrap();
        assert_eq!(report["verdict"], "VERIFIED");
        assert_eq!(report["underlying"]["verdict"], "PASS");
        let source = workspace.join("semantic/changes/change.account.sem");
        let pointer = workspace.join("working/active-change.sem");
        let close = |argv: &[&str]| {
            let before = state();
            let closed = run_native(argv);
            assert!(closed.status.success(), "{closed:?}");
            assert!(closed.stderr.is_empty());
            let after = state();
            assert_eq!(&after[..6], &before[..6]);
            assert_eq!(after[7], before[7]);
            assert_eq!(&after[9..], &before[9..]);
            assert!(!pointer.exists());
            assert_eq!(
                fs::read_to_string(&source).unwrap(),
                "change change.account\n  statement: Confirm the accounting change\n  status: verified\n  provenance: author\n  requires_evidence: evidence.account\n"
            );
            closed
        };
        let reset_close_fixture = || {
            fs::write(&source, change).unwrap();
            fs::write(&pointer, change).unwrap();
            git(&["update-index", "--refresh"]);
        };
        let text_args = ["change", "close", "change.account"];
        let actual = close(&text_args);
        assert_eq!(
            actual.stdout,
            b"OK closed change change.account [verified]\n"
        );

        reset_close_fixture();
        let argv = ["change", "close", "change.account", "--json"];
        let closed = close(&argv);
        assert_eq!(
            closed.stdout,
            b"{\n  \"closed\": \"change.account\",\n  \"lifecycle\": \"verified\"\n}\n"
        );
        preview_refusal(&argv);
        git(&["add", "-f", ".semctx/semantic/changes/change.account.sem"]);
        git(&["commit", "-qm", "commit verified declaration"]);
        let rebuilt = run_native(&["index", "--record", "--json"]);
        assert!(rebuilt.status.success(), "{rebuilt:?}");
        let verify = ["change.account", "--json"];
        for _ in 0..2 {
            let report: Value = serde_json::from_slice(&check("verify", &verify, 0)).unwrap();
            assert_eq!(report["lifecycle"], "verified");
            assert_eq!(report["verdict"], "VERIFIED");
            assert_eq!(report["underlying"]["verdict"], "PASS");
        }
        preview_refusal(&argv);
        preview_refusal(&["change", "verify", "change.account"]);

        let baseline = workspace.join("verification-state.json");
        let earlier = fs::read(&baseline).unwrap();
        let evidence = workspace.join("semantic/evidence.sem");
        let text = fs::read_to_string(&evidence).unwrap();
        fs::write(
            &evidence,
            text.replace("status: tested", "status: proposed"),
        )
        .unwrap();
        git(&["add", "-f", ".semctx/semantic/evidence.sem"]);
        git(&[
            "commit",
            "-qm",
            "record pending evidence on verified declaration",
        ]);
        let rebuilt = run_native(&["index", "--record", "--json"]);
        assert!(rebuilt.status.success(), "{rebuilt:?}");
        let report: Value = serde_json::from_slice(&check("verify", &verify, 0)).unwrap();
        assert_eq!(report["lifecycle"], "verified");
        assert_eq!(report["verdict"], "PARTIAL");
        assert_eq!(report["underlying"]["verdict"], "PASS");
        let wal = workspace.join("semctx.db-wal");
        fs::write(&wal, b"fixture reader refusal").unwrap();
        check("verify", &verify, 1);
        fs::remove_file(wal).unwrap();
        fs::write(&baseline, earlier).unwrap();
        preview_refusal(&["change", "verify", "change.account", "--json"]);
        fs::write(&baseline, b"malformed baseline").unwrap();
        preview_refusal(&["change", "verify", "change.account", "--json"]);
        fs::remove_file(&baseline).unwrap();
        preview_refusal(&["change", "verify", "change.account", "--json"]);
    }
    assert!(!workspace.join("verification-state.json").exists());
}
