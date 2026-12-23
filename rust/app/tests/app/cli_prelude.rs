use std::fs;
use std::io;
use std::process::Command;

#[test]
fn global_options_preserve_bun_dispatch_without_bun() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    for (args, code, stdout, stderr) in [
        (
            &["--help", "status"][..],
            1,
            &include_bytes!("../../../app-cases/help-consumes-command.stdout")[..],
            &[][..],
        ),
        (
            &["status", "--help"][..],
            0,
            &include_bytes!("../../../app-cases/status-help.stdout")[..],
            &[][..],
        ),
        (
            &["definitely-not-a-command"][..],
            2,
            &include_bytes!("../../../app-cases/unknown-command.stdout")[..],
            &include_bytes!("../../../app-cases/unknown-command.stderr")[..],
        ),
        (
            &["control", "verify-authorization", "--help"][..],
            1,
            &[][..],
            &include_bytes!("../../../app-cases/verify-authorization-help-refusal.stderr")[..],
        ),
        (
            &["control", "verify-authorization", "--help", "--version"][..],
            1,
            &[][..],
            &b"ERROR Error: unsupported option(s) for semctx control verify-authorization <request.json>: --help, --version\n"[..],
        ),
        (
            &["status", "--json", "--version"][..],
            3,
            &include_bytes!("../../../app-cases/version-flag-on-status.stdout")[..],
            &[][..],
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(args)
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
        assert_eq!(output.stdout, stdout, "{args:?}");
        assert_eq!(output.stderr, stderr, "{args:?}");
        assert!(fs::read_dir(root.path())?.next().is_none());
    }
    Ok(())
}

#[test]
fn malformed_workspace_is_a_refusal_without_writes_or_bun() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join("fixture-repo"))?;
    let workspace = root.path().join("fixture-repo/.semctx");
    fs::write(&workspace, b"preserve")?;
    let expected_stdout = format!(
        "{{\n  \"path\": {},\n  \"expected\": \"directory\"\n}}\n",
        serde_json::to_string(&std::path::Path::new("fixture-repo").join(".semctx"))?
    );
    for command in ["status", "index-health"] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args([command, "--json", "--root", "fixture-repo"])
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stdout, expected_stdout.as_bytes());
        assert_eq!(
            output.stderr,
            include_bytes!("../../../app-cases/status-malformed-workspace-entry.stderr")
        );
        assert_eq!(fs::read(&workspace)?, b"preserve");
    }
    Ok(())
}

#[test]
fn rejects_unknown_verify_commands_before_reading_workspace_or_hook_input() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join(".semctx");
    fs::write(&workspace, b"preserve")?;
    for (args, hook) in [
        (&["verify", "hook"][..], None),
        (&["verify", "hook", "post-commit"][..], Some("post-commit")),
        (&["verify", "hook", ""][..], Some("")),
        (
            &["verify", "hook", "post-commit", "--version"][..],
            Some("post-commit"),
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(args)
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(1), "{args:?} {output:?}");
        assert_eq!(
            output.stderr,
            format!(
                "ERROR [INVALID_TASK_INPUT] verify hook expects pre-commit or pre-push, got \"{}\"\n",
                hook.unwrap_or("(none)")
            )
            .as_bytes()
        );
        assert_eq!(
            output.stdout,
            format!("{:#}\n", serde_json::json!({"hook": hook})).as_bytes()
        );
    }
    for (args, subcommand) in [
        (&["verify"][..], "(none)"),
        (&["verify", "unknown"][..], "unknown"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(args)
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(2), "{args:?} {output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(
            output.stderr,
            format!("ERROR unknown 'verify' subcommand: {subcommand} (expected: diff, hook)\n")
                .as_bytes()
        );
    }
    assert_eq!(fs::read(&workspace)?, b"preserve");
    assert_eq!(fs::read_dir(root.path())?.count(), 1);
    Ok(())
}

#[test]
fn rejects_unknown_task_context_and_impact_subcommands_before_reading_workspace() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let workspace = root.path().join(".semctx");
    fs::write(&workspace, b"preserve")?;
    for (group, expected) in [
        ("task", "create"),
        ("context", "prepare"),
        ("impact", "diff"),
    ] {
        for (args, subcommand) in [(vec![group], "(none)"), (vec![group, "unknown"], "unknown")] {
            let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
                .args(&args)
                .current_dir(root.path())
                .env("PATH", root.path())
                .output()?;
            assert_eq!(output.status.code(), Some(2), "{args:?} {output:?}");
            assert!(output.stdout.is_empty());
            assert_eq!(
                output.stderr,
                format!(
                    "ERROR unknown '{group}' subcommand: {subcommand} (expected: {expected})\n"
                )
                .as_bytes()
            );
        }
    }
    assert_eq!(fs::read(&workspace)?, b"preserve");
    assert_eq!(fs::read_dir(root.path())?.count(), 1);
    Ok(())
}
