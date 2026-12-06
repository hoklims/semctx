#![cfg(all(
    feature = "v8-overlay-shadow-witness",
    any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    )
))]

use semctx_legacy_ts_observe::observation::capture_dependency_free_v8_request;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

#[test]
#[ignore = "requires the pinned public checkout and its legacy configuration"]
fn captures_the_pinned_dependency_free_v8_checkout() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var_os("SEMCTX_ZOD_CHECKOUT").ok_or("missing checkout")?);
    let at = std::env::var("SEMCTX_ZOD_TIMESTAMP")?;
    let request = capture_dependency_free_v8_request(&root, &at)?;
    let wire: Value = serde_json::from_slice(&request)?;
    let capture = &wire["capture"];
    assert_eq!(capture["capturedAt"], at);
    assert_eq!(capture["bareObservationWitness"], true);
    assert_eq!(
        capture["retainedDependencyInventory"],
        json!({"files":[],"dirs":[]})
    );
    assert_eq!(capture["repositoryInventory"].as_array().unwrap().len(), 89);
    assert_eq!(capture["files"].as_array().unwrap().len(), 68);
    assert_eq!(
        wire["overlay"]["metadata"],
        r#"{"directories":[],"files":{}}"#
    );
    assert_eq!(wire["overlay"]["contents"], json!({}));

    let dependency_directory = root.join("node_modules");
    fs::create_dir(&dependency_directory)?;
    let refused = capture_dependency_free_v8_request(&root, &at);
    fs::remove_dir(&dependency_directory)?;
    assert_eq!(
        refused.unwrap_err().to_string(),
        "expected absent TypeScript overlay dependencies",
    );
    let config_file = root.join(".semctx/config.json");
    let original_config = fs::read(&config_file)?;
    let mut different_config = original_config.clone();
    different_config.push(b' ');
    fs::write(&config_file, different_config)?;
    let refused = capture_dependency_free_v8_request(&root, &at);
    fs::write(config_file, original_config)?;
    assert_eq!(
        refused.unwrap_err().to_string(),
        "unexpected dependency-free TypeScript overlay configuration",
    );
    if let Some(output) = std::env::var_os("SEMCTX_ZOD_REQUEST") {
        fs::write(output, request)?;
    }
    Ok(())
}
