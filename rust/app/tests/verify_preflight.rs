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
