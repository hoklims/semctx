#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use std::path::Path;
use std::process::Command;

#[test]
fn verified_python_replacement_hunks_match_bun_and_repeat_only_the_timestamp() {
    for mode in ["unstaged", "staged"] {
        let output = Command::new("bun")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .arg("rust/app/tests/python-multihunk-verify-witness.ts")
            .args([env!("CARGO_BIN_EXE_semctx"), mode])
            .output()
            .expect("Bun reference process runs");
        assert!(output.status.success(), "{mode}: {output:?}");
    }
}
