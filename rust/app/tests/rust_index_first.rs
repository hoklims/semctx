#![cfg(all(unix, feature = "native-only", feature = "rust-index-preview"))]

use std::fs;
use std::io;
use std::process::Command;

#[test]
fn rust_first_index_refuses_flags_outside_its_explicit_preview() -> io::Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let config = workspace.join("config.json");
    fs::write(&config, b"sentinel")?;
    for args in [
        vec!["index", "--rust-index-preview"],
        vec!["index", "--rust-index-preview", "--json=true"],
        vec!["index", "--rust-index-preview", "--json", "--record=false"],
        vec!["index", "--rust-index-preview", "--json", "--workers", "1"],
        vec!["index", "--rust-index-preview", "--json", "--json"],
        vec!["index", "--rust-index-preview=false", "--json"],
        vec!["index", "--rust-index-preview", "--json", "--root"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(args)
            .current_dir(root)
            .env("PATH", root)
            .output()?;
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).trim_end(),
            "semctx: expected index --json --rust-index-preview [--record] [--root <path>]",
        );
        assert_eq!(fs::read(&config)?, b"sentinel");
        assert_eq!(fs::read_dir(&workspace)?.count(), 1);
    }
    Ok(())
}
