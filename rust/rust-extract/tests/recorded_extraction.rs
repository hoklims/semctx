#![cfg(feature = "pinned-wasm")]

use semctx_rust_extract::{RustSource, extract_rust};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Case {
    name: String,
    files: Vec<RustSource>,
    expected: Value,
}

#[test]
fn matches_recorded_bun_extraction_and_failures() -> Result<(), Box<dyn std::error::Error>> {
    for line in include_str!("fixtures/bun-1.4.3-extraction.jsonl").lines() {
        let case: Case = serde_json::from_str(line)?;
        let observed = match extract_rust(&case.files) {
            Ok(facts) => json!({"ok": facts}),
            Err(error) => json!({"error": error.to_string()}),
        };
        assert_eq!(
            serde_json::to_string(&observed)?,
            serde_json::to_string(&case.expected)?,
            "{}",
            case.name
        );
    }
    Ok(())
}
