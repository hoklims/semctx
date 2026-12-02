use crate::analyze_typescript_root;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{File, symlink_metadata};
use std::io::{Read, Write};
use std::path::Path;

const SDK_LIMIT: u64 = 4 * 1024 * 1024;
const SDK_PROVENANCE: &str = include_str!("../../../tools/rust-ts-r0/provenance.json");

#[derive(Deserialize)]
struct Provenance {
    sdk: SdkIdentity,
}

#[derive(Deserialize)]
struct SdkIdentity {
    descriptor_sha256: String,
}

pub fn analyze_typescript_preview(
    root: &Path,
    case_sensitive: bool,
    bundle: &Path,
) -> Result<Value, String> {
    let compiler = bundle.join(format!("semctx-r0-probe{}", std::env::consts::EXE_SUFFIX));
    let metadata = symlink_metadata(&compiler)
        .map_err(|error| format!("preview compiler unavailable: {error}"))?;
    if !metadata.is_file() {
        return Err("expected regular preview compiler".into());
    }
    let sdk_directory = bundle.join("typescript-sdk");
    let metadata = symlink_metadata(&sdk_directory)
        .map_err(|error| format!("preview SDK unavailable: {error}"))?;
    if !metadata.is_dir() {
        return Err("expected real preview SDK directory".into());
    }
    let sdk = sdk_directory.join("sdk-input.json");
    let unavailable = |error| format!("preview SDK unavailable: {error}");
    let metadata = symlink_metadata(&sdk).map_err(unavailable)?;
    if !metadata.is_file() || metadata.len() > SDK_LIMIT {
        return Err("expected bounded regular preview SDK descriptor".into());
    }
    let mut bytes = Vec::new();
    File::open(sdk)
        .map_err(unavailable)?
        .take(SDK_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(unavailable)?;
    let pinned: Provenance = serde_json::from_str(SDK_PROVENANCE)
        .map_err(|error| format!("invalid embedded SDK provenance: {error}"))?;
    if bytes.len() as u64 > SDK_LIMIT
        || format!("{:x}", Sha256::digest(&bytes)) != pinned.sdk.descriptor_sha256
    {
        return Err("preview SDK digest mismatch".into());
    }
    let mut captured = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
    captured
        .write_all(&bytes)
        .map_err(|error| error.to_string())?;
    let captured = captured.into_temp_path();
    analyze_typescript_root(root, case_sensitive, &compiler, &captured)
}
