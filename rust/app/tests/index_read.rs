use std::io;
use std::path::Path;
use std::process::Command;

#[test]
fn checkpointed_sql_read_commands_match_reference_without_bun_fallback() -> io::Result<()> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let checkout = manifest.join("../..").canonicalize()?;
    let output = Command::new("bun")
        .current_dir(checkout)
        .arg(manifest.join("tests/index-read-witness.ts"))
        .arg(env!("CARGO_BIN_EXE_semctx"))
        .arg(env!("CARGO_BIN_EXE_launcher-bun-fixture"))
        .arg(if cfg!(feature = "native-only") {
            "native-only"
        } else if cfg!(feature = "packaged-fallback") {
            "packaged"
        } else {
            "source"
        })
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
