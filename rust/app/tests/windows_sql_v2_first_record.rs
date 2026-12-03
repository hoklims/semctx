#![cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "sql-v2-windows-first-record-proof"
))]

use std::path::Path;
use std::process::Command;

fn compare_first_record_with_bun(mode: &str) {
    let witness =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sql-v2-first-record-witness.ts");
    let status = Command::new("bun")
        .arg(witness)
        .arg(env!("CARGO_BIN_EXE_semctx"))
        .arg(mode)
        .status()
        .unwrap();
    assert!(status.success(), "Windows SQL v2 witness exited {status}");
}

#[test]
fn windows_sql_v2_first_record_matches_bun() {
    compare_first_record_with_bun("--windows-first-proof");
}

#[cfg(feature = "sql-v2-windows-ordinary-first-record-preview")]
#[test]
fn windows_sql_v2_ordinary_first_record_matches_bun() {
    compare_first_record_with_bun("--windows-ordinary-first-proof");
}
