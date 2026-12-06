#![cfg(all(
    feature = "v8-overlay-shadow-witness",
    any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    )
))]

use semctx_legacy_ts_observe::observation::capture_closed_workspace_v8_request;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

#[test]
#[ignore = "requires two disposable real Git repositories"]
fn captures_real_closed_workspaces_without_a_repository_allowlist()
-> Result<(), Box<dyn std::error::Error>> {
    for (variable, expected_inventory, expected_sources) in [
        ("SEMCTX_SORT_FIXTURE", 9, 1),
        ("SEMCTX_HELLO_FIXTURE", 3, 1),
    ] {
        let path =
            PathBuf::from(std::env::var_os(variable).ok_or("missing fixture")?).canonicalize()?;
        let at = "2026-12-06T00:00:00.000Z";
        let observe = || capture_closed_workspace_v8_request(&path, at);
        let wire: Value = serde_json::from_slice(&observe()?)?;
        assert_eq!(
            wire["capture"]["repositoryInventory"]
                .as_array()
                .unwrap()
                .len(),
            expected_inventory
        );
        assert_eq!(
            wire["capture"]["files"].as_array().unwrap().len(),
            expected_sources
        );
        assert_eq!(
            wire["capture"]["retainedDependencyInventory"],
            json!({"files":[],"dirs":[]})
        );
        let new_head = Command::new("git")
            .current_dir(&path)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Capture witness",
                "-c",
                "user.email=witness@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "Same inputs at another commit",
            ])
            .output()?;
        assert!(
            new_head.status.success(),
            "{}",
            String::from_utf8_lossy(&new_head.stderr)
        );
        assert_eq!(serde_json::from_slice::<Value>(&observe()?)?, wire);

        let attributes = path.join(".git/info/attributes");
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&attributes)?
            .write_all(b"*.ts text eol=lf\n")?;
        let refused = observe();
        fs::remove_file(attributes)?;
        assert_eq!(
            refused.unwrap_err().to_string(),
            "local Git conversion attributes refused"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires a disposable closed workspace fixture"]
fn writes_closed_workspace_request() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var_os("SEMCTX_ZOD_CHECKOUT").ok_or("missing fixture")?)
        .canonicalize()?;
    let at = std::env::var("SEMCTX_ZOD_TIMESTAMP")?;
    let output = std::env::var_os("SEMCTX_ZOD_REQUEST").ok_or("missing capture output")?;
    fs::write(output, capture_closed_workspace_v8_request(&root, &at)?)?;
    Ok(())
}
