#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use std::path::Path;
use std::process::Command;

#[test]
fn dirty_python_recovery_matches_bun_and_preserves_prior_state_on_preflight_refusal() {
    check_recovery(&[]);
}

#[test]
fn staged_python_recovery_and_staged_verify_match_bun() {
    check_recovery(&["--staged"]);
}

#[test]
fn two_file_python_recovery_matches_bun_in_both_staging_modes() {
    check_recovery(&["--two-files"]);
    check_recovery(&["--two-files", "--staged"]);
}

fn check_recovery(args: &[&str]) {
    let output = Command::new("bun")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg("rust/app/tests/python-dirty-recovery-witness.ts")
        .arg(env!("CARGO_BIN_EXE_semctx"))
        .args(args)
        .output()
        .expect("Bun reference process runs");
    assert!(output.status.success(), "{output:?}");
}
