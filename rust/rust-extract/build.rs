#[path = "src/frozen_input.rs"]
mod frozen_input;

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=producer-inputs");
    println!("cargo:rerun-if-env-changed=SEMCTX_PINNED_RUST_BUILD_INPUT");
    if std::env::var_os("CARGO_FEATURE_PINNED_WASM").is_none() {
        return Ok(());
    }
    let input = PathBuf::from(
        std::env::var_os("SEMCTX_PINNED_RUST_BUILD_INPUT")
            .ok_or("missing private Rust producer input directory")?,
    );
    let name = frozen_input::GRAMMAR;
    println!("cargo:rerun-if-changed={}", input.join(name).display());
    let bytes = frozen_input::frozen_grammar(&input)?;
    let out = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing Cargo OUT_DIR")?);
    Ok(std::fs::write(out.join(name), bytes)?)
}
