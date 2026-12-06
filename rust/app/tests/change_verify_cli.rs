#![cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-change-verify-preview"))
))]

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

#[test]
fn change_verify_matches_bun_without_recording_or_changing_evidence() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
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
    let reference = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/cli/src/index.ts")
        .canonicalize()
        .unwrap();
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
    fs::create_dir(root.join("migrations")).unwrap();
    fs::write(
        root.join("migrations/001.sql"),
        "CREATE TABLE account (id INTEGER PRIMARY KEY);\n",
    )
    .unwrap();
    let output = run(Command::new("bun").arg(&reference), &["init", "--json"]);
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
    let output = run(Command::new("bun").arg(&reference), &["index", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert!(workspace.join("semctx.db").is_file());
    let git_client = if cfg!(windows) { "git.exe" } else { "git" };
    let git_executable = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|path| path.join(git_client))
        .find(|path| path.is_file())
        .unwrap();
    #[cfg(unix)]
    let git_only_directory = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let git_only = {
        std::os::unix::fs::symlink(
            git_executable.canonicalize().unwrap(),
            git_only_directory.path().join("git"),
        )
        .unwrap();
        git_only_directory.path()
    };
    #[cfg(windows)]
    let git_only = {
        let directory = git_executable.parent().unwrap();
        for entry in ["bun.exe", "bun.cmd", "bun.bat"] {
            assert!(!directory.join(entry).exists());
        }
        directory
    };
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
    let compare = |verb: &str, args: &[&str], code| {
        let before = state();
        let mut argv = vec!["change", verb];
        argv.extend(args);
        let expected = run(Command::new("bun").arg(&reference), &argv);
        let actual = run(
            Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", git_only),
            &argv,
        );
        assert_eq!(expected.status.code(), Some(code), "{args:?} {expected:?}");
        assert_eq!(actual.status.code(), Some(code), "{args:?} {actual:?}");
        assert_eq!(
            actual.stdout,
            expected.stdout,
            "{args:?}\nactual: {}\nexpected: {}",
            String::from_utf8_lossy(&actual.stdout),
            String::from_utf8_lossy(&expected.stdout)
        );
        assert_eq!(actual.stderr, expected.stderr, "{args:?}");
        assert_eq!(state(), before);
        actual.stdout
    };
    let report: serde_json::Value =
        serde_json::from_slice(&compare("verify", &["Account", "--json"], 0)).unwrap();
    assert_eq!(report["verdict"], "PARTIAL");
    assert_eq!(report["underlying"]["verdict"], "PASS");
    compare(
        "verify",
        &["Account", "--json", "--root", root.to_str().unwrap()],
        0,
    );
    #[cfg(windows)]
    if let Some(alias) = short_path(root)
        && alias != root
    {
        assert_eq!(alias.canonicalize().unwrap(), root.canonicalize().unwrap());
        compare(
            "verify",
            &["Account", "--json", "--root", alias.to_str().unwrap()],
            0,
        );
    }

    compare("verify", &["missing", "--json"], 1);
    compare("verify", &["goal.account", "--json"], 1);
    compare("verify", &["--json"], 1);
    if cfg!(unix) {
        compare("verify", &["change.account", "--fail-on", "partial"], 3);
        compare("verify", &[], 1);
        compare("close", &["Account", "--json"], 1);
        compare("close", &["Account"], 1);
        compare("close", &["missing", "--json"], 1);
        compare("close", &["goal.account", "--json"], 1);
        compare("close", &["--json"], 1);
    }

    let preview_refusal = |arguments: &[&str]| {
        let before = state();
        let actual = run(
            Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", git_only),
            arguments,
        );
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
            let output = run(
                Command::new("bun")
                    .env("SEMCTX_FIXTURE_JUNCTION_TARGET", target)
                    .env("SEMCTX_FIXTURE_JUNCTION_LINK", link),
                &[
                    "-e",
                    r#"import { symlinkSync } from "node:fs"; symlinkSync(process.env.SEMCTX_FIXTURE_JUNCTION_TARGET, process.env.SEMCTX_FIXTURE_JUNCTION_LINK, "junction");"#,
                ],
            );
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
        let output = run(
            Command::new("bun").arg(&reference),
            &["index", "--record", "--json"],
        );
        assert!(output.status.success(), "{output:?}");
        compare("close", &["change.account", "--json"], 1);
        compare("close", &["missing", "--json"], 1);
        fs::remove_file(workspace.join("verification-state.json")).unwrap();
    }
    #[cfg(unix)]
    {
        let baseline = workspace.join("verification-state.json");
        let output = run(
            Command::new("bun").arg(&reference),
            &["index", "--record", "--json"],
        );
        assert!(output.status.success(), "{output:?}");
        let recorded = fs::read(&baseline).unwrap();
        let original: serde_json::Value = serde_json::from_slice(&recorded).unwrap();
        assert_eq!(original["version"], 3);
        assert_eq!(original["verdict"], "PASS");
        let report: serde_json::Value =
            serde_json::from_slice(&compare("verify", &["change.account", "--json"], 0)).unwrap();
        assert_eq!(report["verdict"], "PARTIAL");
        assert_eq!(report["underlying"]["verdict"], "PASS");
        compare("close", &["change.account", "--json"], 1);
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
                serde_json::json!("WARN")
            } else if key == "recordedAt" {
                serde_json::json!("2000-01-01T00:00:00.000Z")
            } else {
                serde_json::json!(format!("sha256:{}", "0".repeat(64)))
            };
            let mut raw = serde_json::to_string_pretty(&forged).unwrap();
            raw.push('\n');
            fs::write(&baseline, raw).unwrap();
            preview_refusal(&witness);
        }
        fs::write(&baseline, &recorded).unwrap();
        let wal = workspace.join("semctx.db-wal");
        fs::write(&wal, b"fixture reader refusal").unwrap();
        compare("verify", &["change.account", "--json"], 1);
        compare("verify", &["change.account", "--json", "--root", "."], 1);
        fs::write(&baseline, b"malformed v3").unwrap();
        compare("verify", &["change.account", "--json"], 1);
        fs::write(&baseline, &recorded).unwrap();
        fs::remove_file(&wal).unwrap();
        let shm = workspace.join("semctx.db-shm");
        fs::write(&shm, []).unwrap();
        compare("verify", &["change.account", "--json"], 1);
        fs::remove_file(&shm).unwrap();
        {
            use std::io::{BufRead, BufReader};
            use std::process::{Child, Stdio};
            struct HeldWal(Child);
            impl Drop for HeldWal {
                fn drop(&mut self) {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
            let mut writer = HeldWal(Command::new("bun")
                .current_dir(root)
                .args(["-e", r#"
                    import { Database } from "bun:sqlite";
                    const db = new Database(".semctx/semctx.db");
                    db.exec("PRAGMA journal_mode=WAL; BEGIN IMMEDIATE; CREATE TABLE held_fixture (x TEXT);");
                    console.log("held");
                    for await (const _ of Bun.stdin.stream()) break;
                "#])
                .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap());
            let mut ready = String::new();
            BufReader::new(writer.0.stdout.take().unwrap())
                .read_line(&mut ready)
                .unwrap();
            assert_eq!(ready, "held\n");
            assert!(wal.exists() && shm.exists());
            compare("verify", &["change.account", "--json"], 1);
            assert!(writer.0.try_wait().unwrap().is_none());
        }
        let rebuilt = run(
            Command::new("bun").arg(&reference),
            &["index", "--record", "--json"],
        );
        assert!(rebuilt.status.success(), "{rebuilt:?}");
        let recorded = fs::read(&baseline).unwrap();
        let journal = workspace.join("semctx.db-journal");
        fs::write(&journal, []).unwrap();
        let before = state();
        let journal_reference = run(Command::new("bun").arg(&reference), &witness);
        assert!(journal_reference.status.success(), "{journal_reference:?}");
        assert_eq!(state(), before);
        preview_refusal(&witness);
        fs::remove_file(journal).unwrap();

        git(&[
            "commit",
            "--allow-empty",
            "-qm",
            "move head beyond recorded evidence",
        ]);
        let rebuilt = run(Command::new("bun").arg(&reference), &["index", "--json"]);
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
            compare("verify", &["change.account", "--json"], 1);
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
    let output = run(Command::new("bun").arg(&reference), &["index", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value =
        serde_json::from_slice(&compare("verify", &["change.account", "--json"], 0)).unwrap();
    assert_eq!(report["verdict"], "VERIFIED");
    if cfg!(unix) {
        compare(
            "verify",
            &["change.account", "--format=json", "--fail-on=partial"],
            0,
        );
        compare("verify", &["change.account"], 0);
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
        let output = run(
            Command::new("bun").arg(&reference),
            &["index", "--record", "--json"],
        );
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
        let close = |command: &mut Command| {
            let before = state();
            let closed = run(command, &argv);
            assert!(closed.status.success(), "{closed:?}");
            assert!(closed.stderr.is_empty());
            let after = state();
            assert_eq!(&after[..6], &before[..6]);
            assert_eq!(after[7], before[7]);
            assert_eq!(&after[9..], &before[9..]);
            assert!(!pointer.exists());
            (closed.stdout, fs::read(&source).unwrap())
        };
        let expected = close(Command::new("bun").arg(&reference));
        assert_eq!(
            expected.0,
            b"{\n  \"closed\": \"change.account\",\n  \"lifecycle\": \"verified\"\n}\n"
        );
        assert_eq!(
            expected.1,
            b"change change.account\n  statement: Confirm the accounting change\n  status: verified\n  provenance: author\n  requires_evidence: evidence.account\n"
        );
        fs::write(&source, change).unwrap();
        fs::write(&pointer, change).unwrap();
        git(&["update-index", "--refresh"]);
        let actual = close(Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", git_only));
        assert_eq!(actual, expected);
        preview_refusal(&argv);
        fs::remove_file(baseline).unwrap();
    }
    #[cfg(unix)]
    {
        let output = run(
            Command::new("bun").arg(&reference),
            &["index", "--record", "--json"],
        );
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value =
            serde_json::from_slice(&compare("verify", &["change.account", "--json"], 0)).unwrap();
        assert_eq!(report["verdict"], "VERIFIED");
        assert_eq!(report["underlying"]["verdict"], "PASS");
        let source = workspace.join("semantic/changes/change.account.sem");
        let pointer = workspace.join("working/active-change.sem");
        let close = |command: &mut Command, argv: &[&str]| {
            let before = state();
            let closed = run(command, argv);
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
        let expected = close(Command::new("bun").arg(&reference), &text_args);
        reset_close_fixture();
        let actual = close(
            Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", git_only),
            &text_args,
        );
        assert_eq!(actual.stdout, expected.stdout);
        assert_eq!(
            actual.stdout,
            b"OK closed change change.account [verified]\n"
        );

        reset_close_fixture();
        let argv = ["change", "close", "change.account", "--json"];
        let closed = close(
            Command::new(env!("CARGO_BIN_EXE_semctx")).env("PATH", git_only),
            &argv,
        );
        assert_eq!(
            closed.stdout,
            b"{\n  \"closed\": \"change.account\",\n  \"lifecycle\": \"verified\"\n}\n"
        );
        let after = state();
        preview_refusal(&argv);
        use std::os::unix::fs::MetadataExt;
        let inode = fs::metadata(&source).unwrap().ino();
        let repeated = run(Command::new("bun").arg(&reference), &argv);
        assert!(repeated.status.success(), "{repeated:?}");
        assert_eq!(repeated.stdout, closed.stdout);
        assert_ne!(fs::metadata(source).unwrap().ino(), inode);
        assert_eq!(state(), after);
        git(&["add", "-f", ".semctx/semantic/changes/change.account.sem"]);
        git(&["commit", "-qm", "commit verified declaration"]);
        let rebuilt = run(
            Command::new("bun").arg(&reference),
            &["index", "--record", "--json"],
        );
        assert!(rebuilt.status.success(), "{rebuilt:?}");
        let verify = ["change.account", "--json"];
        for _ in 0..2 {
            let report: serde_json::Value =
                serde_json::from_slice(&compare("verify", &verify, 0)).unwrap();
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
        let rebuilt = run(
            Command::new("bun").arg(&reference),
            &["index", "--record", "--json"],
        );
        assert!(rebuilt.status.success(), "{rebuilt:?}");
        let report: serde_json::Value =
            serde_json::from_slice(&compare("verify", &verify, 0)).unwrap();
        assert_eq!(report["lifecycle"], "verified");
        assert_eq!(report["verdict"], "PARTIAL");
        assert_eq!(report["underlying"]["verdict"], "PASS");
        let wal = workspace.join("semctx.db-wal");
        fs::write(&wal, b"fixture reader refusal").unwrap();
        compare("verify", &verify, 1);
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
