#![cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "sql-v2-windows-first-record-proof"
))]

use std::path::Path;
use std::process::Command;

#[test]
fn windows_sql_v2_first_record_matches_bun() {
    let witness =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sql-v2-first-record-witness.ts");
    let status = Command::new("bun")
        .arg(witness)
        .arg(env!("CARGO_BIN_EXE_semctx"))
        .arg("--windows-first-proof")
        .status()
        .unwrap();
    assert!(status.success(), "Windows SQL v2 witness exited {status}");
}
