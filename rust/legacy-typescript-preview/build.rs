use sha2::{Digest, Sha256};
use std::io;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=producer-inputs");
    println!("cargo:rerun-if-env-changed=SEMCTX_LEGACY_TS_BUILD_INPUT");
    if std::env::var_os("CARGO_FEATURE_EMBEDDED_LEGACY_TYPESCRIPT").is_none() {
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
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() > 12 * 1024 * 1024 {
            return Err(io::Error::other(format!("invalid pinned producer file: {name}")).into());
        }
        let bytes = std::fs::read(path)?;
        if format!("{:x}", Sha256::digest(&bytes)) != expected {
            return Err(
                io::Error::other(format!("pinned producer digest mismatch: {name}")).into(),
            );
        }
        std::fs::write(output.join(name), bytes)?;
    }
    Ok(())
}
