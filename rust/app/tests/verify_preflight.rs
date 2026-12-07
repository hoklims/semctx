use std::io;
use std::process::Command;

#[test]
fn verify_preflight_reports_original_outcomes_without_bun_or_git() -> io::Result<()> {
    let workspace = tempfile::tempdir()?;
    type Case = (&'static [&'static str], i32, &'static [u8], &'static [u8]);
    let cases: &[Case] = &[
        (
            &[
                "--dry-run",
                "--from-file",
                "absent.diff",
                "--staged",
                "--strict",
            ],
            0,
            include_bytes!("../../app-cases/verify-preflight-file.stdout"),
            include_bytes!("../../app-cases/verify-preflight-file.stderr"),
        ),
        (
            &[
                "--record",
                "--base",
                "main",
                "--from-file",
                "absent.diff",
                "--staged",
            ],
            1,
            include_bytes!("../../app-cases/verify-preflight-record-range.stdout"),
            include_bytes!("../../app-cases/verify-preflight-record-range.stderr"),
        ),
        (
            &["--dry-run", "--base=-main", "--head=-topic"],
            1,
            include_bytes!("../../app-cases/verify-preflight-invalid-range-head.stdout"),
            include_bytes!("../../app-cases/verify-preflight-invalid-range-head.stderr"),
        ),
    ];
    for &(args, code, stdout, stderr) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["verify", "diff"])
            .args(args)
            .current_dir(workspace.path())
            .env("PATH", workspace.path())
            .output()?;
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert_eq!(output.stdout, stdout);
        assert_eq!(output.stderr, stderr);
    }
    assert!(workspace.path().read_dir()?.next().is_none());
    Ok(())
}

#[test]
fn verify_preflight_delegates_when_git_analysis_or_report_writes_are_needed() -> io::Result<()> {
    let workspace = tempfile::tempdir()?;
    std::fs::write(workspace.path().join("caller-directory"), [])?;
    std::fs::copy(
        env!("CARGO_BIN_EXE_launcher-bun-fixture"),
        workspace
            .path()
            .join(format!("bun{}", std::env::consts::EXE_SUFFIX)),
    )?;
    let (launcher, entry) = if cfg!(feature = "packaged-fallback") {
        let launcher = workspace
            .path()
            .join(format!("semctx{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(env!("CARGO_BIN_EXE_semctx"), &launcher)?;
        let entry = workspace.path().join("semctx.js");
        std::fs::write(&entry, [])?;
        (launcher, Some(entry))
    } else {
        (env!("CARGO_BIN_EXE_semctx").into(), None)
    };
    for args in [
        &["--dry-run", "--base", "main"][..],
        &["--dry-run", "--head", "topic"][..],
        &["--dry-run", "--output", "report.json"][..],
        &[][..],
    ] {
        let mut command = Command::new(&launcher);
        if let Some(entry) = &entry {
            command.env("SEMCTX_EXPECT_ENTRYPOINT", entry);
        }
        let output = command
            .args(["verify", "diff"])
            .args(args)
            .current_dir(workspace.path())
            .env("PATH", workspace.path())
            .output()?;
        assert_eq!(output.status.code(), Some(37), "{output:?}");
        let forwarded = ["verify", "diff"]
            .into_iter()
            .chain(args.iter().copied())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(output.stdout, format!("{forwarded}\n").as_bytes());
    }
    Ok(())
}

#[test]
fn verify_dry_run_resolves_ordinary_refs_without_opening_an_index() -> io::Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path().join("repository with spaces");
    std::fs::create_dir(&root)?;
    let git_name = format!("git{}", std::env::consts::EXE_SUFFIX);
    let git_executable = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|entry| entry.join(&git_name))
        .find(|candidate| candidate.is_file())
        .expect("Git is required for verification");
    #[cfg(unix)]
    let git_path = {
        let git_only = workspace.path().join("git-only");
        std::fs::create_dir(&git_only)?;
        std::os::unix::fs::symlink(git_executable.canonicalize()?, git_only.join(&git_name))?;
        git_only
    };
    #[cfg(not(unix))]
    let git_path = git_executable.parent().unwrap().to_path_buf();
    assert!(
        !git_path
            .join(format!("bun{}", std::env::consts::EXE_SUFFIX))
            .exists()
    );
    let git = |args: &[&str]| -> io::Result<String> {
        let output = Command::new(&git_executable)
            .current_dir(&root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", workspace.path().join("no-config"))
            .args(args)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    git(&["init", "--template=", "-qb", "main"])?;
    std::fs::write(
        root.join("schema.sql"),
        "create table fixture(id integer);\n",
    )?;
    git(&["add", "-f", "--", "schema.sql"])?;
    let commit = |message| {
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-qm",
            message,
        ])
    };
    commit("base")?;
    let base = git(&["rev-parse", "HEAD"])?;
    git(&["checkout", "-qb", "topic"])?;
    commit("tip")?;
    let head = git(&["rev-parse", "HEAD"])?;
    let index = root.join(".git/index");
    let index_before = std::fs::read(&index)?;
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args([
                "verify",
                "diff",
                "--dry-run",
                "--root",
                "repository with spaces",
            ])
            .args(args)
            .current_dir(workspace.path())
            .env("PATH", &git_path)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", workspace.path().join("no-config"))
            .output()
    };
    let success = run(&["--base", "main", "--format", "github", "--strict"])?;
    assert_eq!(success.status.code(), Some(0), "{success:?}");
    assert!(success.stderr.is_empty());
    assert_eq!(success.stdout, format!(
        "\nDry run — no analysis, no artifact, no state change\n  base      : main\n  head      : HEAD\n  mergeBase : {base}\n  range     : {}..{}\n  format    : github\n  fail-on   : warn\n",
        &base[..12], &head[..12]
    ).as_bytes());
    let named_head = run(&["--staged", "--head", "main"])?;
    assert_eq!(named_head.status.code(), Some(0), "{named_head:?}");
    assert!(named_head.stderr.is_empty());
    assert_eq!(named_head.stdout, b"\nDry run \xe2\x80\x94 no analysis, no artifact, no state change\n  base      : (none)\n  head      : main\n  mergeBase : (n/a)\n  range     : staged changes\n  format    : text\n  fail-on   : block\n");
    let invalid = run(&["--base", "absent"])?;
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    assert_eq!(invalid.stdout, b"{\n  \"base\": \"absent\"\n}\n");
    assert_eq!(invalid.stderr, b"ERROR [GIT_BASE_UNAVAILABLE] base ref \"absent\" is not available locally. In CI, check out with full history (fetch-depth: 0); semctx never fetches implicitly.\n");
    let invalid = run(&["--base", "main", "--head", "absent"])?;
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    assert_eq!(invalid.stdout, b"{\n  \"head\": \"absent\"\n}\n");
    assert_eq!(
        invalid.stderr,
        b"ERROR [GIT_ERROR] head ref \"absent\" does not exist locally.\n"
    );

    assert_eq!(std::fs::read(index)?, index_before);
    assert!(!root.join(".semctx").exists());
    assert!(!workspace.path().join(".semctx").exists());
    Ok(())
}
