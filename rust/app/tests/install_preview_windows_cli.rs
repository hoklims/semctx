#![cfg(all(windows, feature = "native-only"))]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn collect_files(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn visit(path: &Path, entries: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for entry in path.read_dir().unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let path = entry.path();
            if kind.is_dir() {
                entries.insert(path.clone(), None);
                visit(&path, entries);
            } else {
                assert!(kind.is_file(), "{path:?}");
                entries.insert(path.clone(), Some(fs::read(path).unwrap()));
            }
        }
    }
    let mut entries = BTreeMap::new();
    visit(root, &mut entries);
    entries
}

#[test]
fn install_skip_setup_with_absent_hosts_matches_bun_without_writes() {
    let temporary = tempfile::tempdir().unwrap();
    let fixture = semctx_index_publication::canonical_repository_path(temporary.path()).unwrap();
    let root = fixture.join("repository with spaces");
    let bin = fixture.join("commands");
    let home = fixture.join("home");
    for directory in [&root, &bin, &home] {
        fs::create_dir(directory).unwrap();
    }
    let tools = Command::new("bun")
        .args([
            "-p",
            "JSON.stringify([Bun.version, process.execPath, Bun.which('git')])",
        ])
        .output()
        .unwrap();
    assert!(tools.status.success(), "{tools:?}");
    let [version, bun, git]: [String; 3] = serde_json::from_slice(&tools.stdout).unwrap();
    assert_eq!(version, "1.4.3");
    let git_path = Path::new(&git);
    let git_directory =
        semctx_index_publication::canonical_repository_path(git_path.parent().unwrap()).unwrap();
    let path = std::env::join_paths([&bin, &git_directory]).unwrap();
    let git_config = home.join("fixture.gitconfig");
    fs::write(&git_config, "").unwrap();
    let git = |args: &[&str]| {
        let output = Command::new(git_path)
            .current_dir(&root)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
    };
    git(&["init", "-qb", "main"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "ordinary Windows repository",
    ]);
    fs::write(root.join(".semctx"), b"workspace entry conflict\n").unwrap();

    let run = |cmd: &mut Command, arguments: &[&str], search: &OsStr, extensions: &str| {
        cmd.current_dir(&root)
            .env("NO_COLOR", "1")
            .env("BUN_RUNTIME_TRANSPILER_CACHE_PATH", "0")
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("CODEX_HOME", home.join("codex"))
            .env("CLAUDE_CONFIG_DIR", home.join("claude"))
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", search)
            .env("PATHEXT", extensions)
            .args(arguments)
            .output()
            .unwrap()
    };
    let extensions = ".COM;.EXE;.BAT;.CMD";
    let capabilities = run(
        &mut Command::new(&bun),
        &[
            "-p",
            "JSON.stringify(['bun', 'codex', 'claude'].map((name) => Bun.which(name)))",
        ],
        &path,
        extensions,
    );
    assert!(capabilities.status.success(), "{capabilities:?}");
    assert_eq!(
        serde_json::from_slice::<[Option<String>; 3]>(&capabilities.stdout).unwrap(),
        [None, None, None],
    );
    let reference = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/cli/src/index.ts");
    let native = |arguments: &[&str], search: &OsStr, path_extensions| {
        run(
            &mut Command::new(env!("CARGO_BIN_EXE_semctx")),
            arguments,
            search,
            path_extensions,
        )
    };
    let request = ["install", "--dry-run", "--json", "--skip-setup"];
    let apply = ["install", "--json", "--skip-setup"];
    let explicit_apply = ["install", "--json", "--skip-setup", "--dry-run=false"];
    let before = collect_files(&fixture);
    for (base, dry_run) in [
        (request.as_slice(), true),
        (apply.as_slice(), false),
        (explicit_apply.as_slice(), false),
    ] {
        for extra in [
            &[][..],
            &["--host=all"],
            &["--host=codex"],
            &["--host=claude"],
            &["--host"],
            &["--host=omp"],
            &["--root", root.to_str().unwrap()],
        ] {
            let arguments = [base, extra].concat();
            let wanted = run(
                Command::new(&bun).arg(&reference),
                &arguments,
                &path,
                extensions,
            );
            assert_eq!(wanted.status.code(), Some(1), "{arguments:?} {wanted:?}");
            assert!(wanted.stderr.is_empty(), "{arguments:?} {wanted:?}");
            let got = native(&arguments, &path, extensions);
            assert_eq!(
                got.status.code(),
                wanted.status.code(),
                "{arguments:?} {got:?}"
            );
            assert_eq!(got.stdout, wanted.stdout, "{arguments:?}");
            assert_eq!(got.stderr, wanted.stderr, "{arguments:?}");
            let report: serde_json::Value = serde_json::from_slice(&got.stdout).unwrap();
            if matches!(extra, ["--host"] | ["--host=omp"]) {
                assert_eq!(report["error"]["code"], "INVALID_TASK_INPUT");
            } else {
                assert_eq!(report["dryRun"], dry_run);
                assert_eq!(report["workspace"]["status"], "skipped");
                assert_eq!(report["workspace"]["root"], root.to_str().unwrap());
            }
            assert_eq!(collect_files(&fixture), before);
        }
    }

    let text = ["install", "--dry-run", "--skip-setup"];
    for extra in [
        &[][..],
        &["--host=all"],
        &["--root", root.to_str().unwrap()],
    ] {
        let arguments = [text.as_slice(), extra].concat();
        let wanted = run(
            Command::new(&bun).arg(&reference),
            &arguments,
            &path,
            extensions,
        );
        assert_eq!(wanted.status.code(), Some(1), "{arguments:?} {wanted:?}");
        assert_eq!(
            wanted.stderr,
            b"ERROR installation is incomplete (see the recovery step below)\n"
        );
        assert_eq!(collect_files(&fixture), before);
        let got = native(&arguments, &path, extensions);
        assert_eq!(
            got.status.code(),
            wanted.status.code(),
            "{arguments:?} {got:?}"
        );
        assert_eq!(got.stdout, wanted.stdout, "{arguments:?}");
        assert_eq!(got.stderr, wanted.stderr, "{arguments:?}");
        assert_eq!(collect_files(&fixture), before);
    }

    let assert_refused = |arguments: &[&str], search: &OsStr, extensions, before| {
        let refused = native(arguments, search, extensions);
        assert_eq!(refused.status.code(), Some(2), "{arguments:?} {refused:?}");
        assert!(refused.stdout.is_empty(), "{arguments:?} {refused:?}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("outside native preview scope"));
        assert_eq!(&collect_files(&fixture), before);
    };
    for (arguments, extensions) in [
        (request.to_vec(), ".EXE;..\\CMD"),
        (text.to_vec(), ".EXE;..\\CMD"),
        (vec!["install", "--skip-setup"], extensions),
        (vec!["install", "--dry-run"], extensions),
        (
            vec!["install", "--dry-run", "--skip-setup", "--host=codex"],
            extensions,
        ),
        (vec!["install", "--dry-run", "--json"], extensions),
        (vec!["install", "--json"], extensions),
        (vec!["install", "--dry-run=false", "--json"], extensions),
        (
            [request.as_slice(), &["--root", r"\\invalid.example\share"]].concat(),
            extensions,
        ),
    ] {
        assert_refused(&arguments, &path, extensions, &before);
    }
    let aliases = tempfile::tempdir().unwrap();
    let alias_root = semctx_index_publication::canonical_repository_path(aliases.path()).unwrap();
    let direct = alias_root.join("direct");
    let ancestor = alias_root.join("ancestor");
    for (alias, target) in [(&direct, &bin), (&ancestor, &fixture)] {
        let junction = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(alias)
            .arg(target)
            .output()
            .unwrap();
        assert!(junction.status.success(), "{junction:?}");
    }
    for alias in [&direct, &ancestor.join("commands")] {
        let linked_path = std::env::join_paths([alias, &git_directory]).unwrap();
        assert_refused(&request, &linked_path, extensions, &before);
        assert_refused(&text, &linked_path, extensions, &before);
    }
    let linked_root = ancestor.join(root.file_name().unwrap());
    for base in [request.as_slice(), text.as_slice()] {
        assert_refused(
            &[base, &["--root", linked_root.to_str().unwrap()]].concat(),
            &path,
            extensions,
            &before,
        );
    }
    fs::remove_dir(&direct).unwrap();
    fs::remove_dir(&ancestor).unwrap();

    fs::write(
        bin.join("CoDeX.CmD"),
        "@echo called > unexpected-host-call\r\n",
    )
    .unwrap();
    let before = collect_files(&fixture);
    assert_refused(&request, &path, extensions, &before);
    assert_refused(&apply, &path, extensions, &before);
    assert_refused(&text, &path, extensions, &before);
    assert!(!root.join("unexpected-host-call").exists());
}
