#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use std::path::Path;
use std::process::Command;

#[test]
fn dirty_python_recovery_matches_bun_and_preserves_prior_state_on_preflight_refusal() {
    let output = Command::new("bun")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg("rust/app/tests/python-dirty-recovery-witness.ts")
        .arg(env!("CARGO_BIN_EXE_semctx"))
        .output()
        .expect("Bun reference process runs");
    assert!(output.status.success(), "{output:?}");
}
