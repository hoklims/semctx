#![cfg(all(
    unix,
    feature = "native-only",
    feature = "python-index-first-record-preview"
))]

use std::path::Path;
use std::process::Command;

#[test]
fn provided_python_git_diff_reports_unbound_source_in_both_protocols() {
    for flag in [None, Some("--staged")] {
        let output = Command::new("bun")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .arg("packages/mcp-server/test/python-provided-verify-witness.ts")
            .arg(env!("CARGO_BIN_EXE_semctx"))
            .args(flag)
            .output()
            .expect("Bun reference process runs");
        assert!(output.status.success(), "{output:?}");
    }
}
