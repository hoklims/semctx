#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use std::path::Path;
use std::process::Command;

#[test]
fn dirty_python_verification_reads_the_exact_bun_rebuilt_index_without_writing() {
    let output = Command::new("bun")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg("rust/app/tests/python-dirty-read-witness.ts")
        .arg(env!("CARGO_BIN_EXE_semctx"))
        .output()
        .expect("Bun reference process runs");
    assert!(output.status.success(), "{output:?}");
}
