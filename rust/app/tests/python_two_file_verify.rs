#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use std::path::Path;
use std::process::Command;

#[test]
fn verified_python_replacements_across_two_files_match_bun_without_recording() {
    for mode in ["unstaged", "staged"] {
        check(mode);
    }
}

#[test]
fn mixed_python_staged_report_uses_only_the_staged_replacement() {
    check("mixed");
}

fn check(mode: &str) {
    let output = Command::new("bun")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg("rust/app/tests/python-two-file-verify-witness.ts")
        .args([env!("CARGO_BIN_EXE_semctx"), mode])
        .output()
        .expect("Bun reference process runs");
    assert!(output.status.success(), "{mode}: {output:?}");
}
