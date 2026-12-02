#[path = "src/frozen_input.rs"]
mod frozen_input;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=producer-inputs");
    println!("cargo:rerun-if-env-changed=SEMCTX_LEGACY_TS_BUILD_INPUT");
    let windows_witness = std::env::var_os("CARGO_CFG_WINDOWS").is_some()
        && std::env::var_os("CARGO_FEATURE_WINDOWS_OBSERVATION_WITNESS").is_some();
    if std::env::var_os("CARGO_FEATURE_EMBEDDED_LEGACY_TYPESCRIPT").is_none() && !windows_witness {
        return Ok(());
    }
    let input = PathBuf::from(
        std::env::var_os("SEMCTX_LEGACY_TS_BUILD_INPUT")
            .ok_or("embedded-legacy-typescript requires generated private build inputs")?,
    );
    let output = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing Cargo OUT_DIR")?);
    for line in include_str!("producer-inputs").lines() {
        let (expected, name) = line
            .split_once(' ')
            .ok_or("invalid pinned producer manifest")?;
        if !matches!(name, "analyzer.js" | "sdk.json" | "typescript.js") {
            return Err("unsupported pinned producer input".into());
        }
        let path = input.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes = frozen_input::read_frozen_input(&path, expected)?;
        std::fs::write(output.join(name), bytes)?;
    }
    Ok(())
}
