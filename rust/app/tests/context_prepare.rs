#![cfg(any(unix, windows))]

use std::path::Path;
use std::process::Command;

#[test]
fn context_prepare_matches_reference_output_storage_and_partial_failures() {
    let cwd = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let flavor = if cfg!(feature = "native-only") {
        "native-only"
    } else if cfg!(feature = "packaged-fallback") {
        "packaged"
    } else {
        "source"
    };
    let output = Command::new("bun")
        .current_dir(cwd)
        .arg("rust/app/tests/context-prepare-witness.ts")
        .arg(env!("CARGO_BIN_EXE_semctx"))
        .arg(env!("CARGO_BIN_EXE_launcher-bun-fixture"))
        .arg(flavor)
        .output()
        .expect("Bun reference process runs");
    assert!(output.status.success(), "{output:?}");
}
