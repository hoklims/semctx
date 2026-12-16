use crate::{
    CapturedSources, analyze::observe_typescript, analyze_typescript_root, project_ordinary_value,
    sidecar::build_sidecar,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{File, symlink_metadata};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

const SDK_LIMIT: u64 = 4 * 1024 * 1024;
const COMPILER_LIMIT: u64 = 128 * 1024 * 1024;
const SDK_PROVENANCE: &str = include_str!("../../../tools/rust-ts-r0/provenance.json");

#[derive(Deserialize)]
struct Provenance {
    composition: Composition,
    sdk: SdkIdentity,
}

#[derive(Deserialize)]
struct Composition {
    compiler_version: String,
}

#[derive(Deserialize)]
struct SdkIdentity {
    descriptor_sha256: String,
}

pub(crate) struct PreviewAssets {
    pub(crate) compiler: PathBuf,
    pub(crate) sdk: VerifiedSdk,
    pub(crate) dialect: String,
}

// Keep the verified bytes, never a path that could change before compilation.
pub(crate) struct VerifiedSdk(Vec<u8>);

impl VerifiedSdk {
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn write_temp_path(&self) -> Result<tempfile::TempPath, String> {
        let mut captured = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
        captured
            .write_all(&self.0)
            .map_err(|error| error.to_string())?;
        Ok(captured.into_temp_path())
    }

    pub(crate) fn into_temp_path(self) -> Result<tempfile::TempPath, String> {
        self.write_temp_path()
    }
}

pub fn analyze_typescript_preview(
    root: &Path,
    case_sensitive: bool,
    bundle: &Path,
) -> Result<Value, String> {
    let assets = preview_assets(bundle)?;
    let sdk = assets.sdk.into_temp_path()?;
    analyze_typescript_root(root, case_sensitive, &assets.compiler, &sdk)
}

pub fn analyze_typescript_preview_snapshot(
    root: &Path,
    case_sensitive: bool,
    bundle: &Path,
) -> Result<Value, String> {
    observe_typescript_preview_snapshot(root, case_sensitive, bundle).map(|(_, snapshot)| snapshot)
}

pub fn observe_typescript_preview_snapshot(
    root: &Path,
    case_sensitive: bool,
    bundle: &Path,
) -> Result<(CapturedSources, Value), String> {
    let assets = preview_assets(bundle)?;
    let artifact = compiler_digest(&assets.compiler)?;
    let sdk = assets.sdk.into_temp_path()?;
    let (capture, batch) = observe_typescript(root, case_sensitive, &assets.compiler, &sdk)?;
    let rows = project_ordinary_value(&batch)?;
    let (sidecar, analysis_input_hash) =
        build_sidecar(&capture, &batch, &assets.dialect, &artifact)?;
    let repository = sidecar["scope"]["repositoryIdentity"]
        .as_str()
        .ok_or("missing TypeScript repository identity")?;
    let workspace = workspace_projection(repository, capture.package.as_deref(), &rows)?;
    Ok((
        capture,
        json!({"rows": rows, "sidecar": sidecar, "workspace": workspace, "analysisInputHash": analysis_input_hash}),
    ))
}

pub(crate) fn workspace_projection(
    repository: &str,
    package: Option<&str>,
    rows: &Value,
) -> Result<Value, String> {
    let mut workspace = json!({"schemaVersion": 1, "repositoryId": repository, "nodes": [], "edges": [], "candidates": [], "diagnostics": []});
    let Some(package) = package else {
        return Ok(workspace);
    };
    let evidence = json!([{"manifestPath": "package.json", "field": "name", "value": package}]);
    workspace["nodes"] = json!([{"id": "workspace:.", "kind": "package", "root": ".", "identity": package, "evidence": evidence}]);
    let mut edges = Vec::new();
    for node in rows["graph"]["nodes"]
        .as_array()
        .ok_or("missing TypeScript graph nodes")?
    {
        if matches!(
            node["kind"].as_str(),
            Some("module" | "test" | "document" | "migration")
        ) {
            let id = node["id"]
                .as_str()
                .ok_or("missing TypeScript workspace member id")?;
            edges.push(json!({"id": format!("contained_in_workspace:{id}->workspace:."), "kind": "contained_in_workspace", "from": id, "to": "workspace:.", "evidence": evidence}));
        }
    }
    edges.push(json!({"id": format!("workspace_member_of:workspace:.->{repository}"), "kind": "workspace_member_of", "from": "workspace:.", "to": repository, "evidence": evidence}));
    workspace["edges"] = json!(edges);
    Ok(workspace)
}

pub(crate) fn compiler_digest(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    hash_compiler(file, COMPILER_LIMIT)
}

fn hash_compiler(input: impl Read, limit: u64) -> Result<String, String> {
    let mut digest = Sha256::new();
    // Apply the bound before buffering so a refill cannot read past the
    // first excess byte. Each observation still checks the entire binary.
    let mut reader = BufReader::with_capacity(128 * 1024, input.take(limit + 1));
    if std::io::copy(&mut reader, &mut digest).map_err(|error| error.to_string())? > limit {
        return Err("preview compiler exceeds identity limit".into());
    }
    Ok(format!("sha256:{:x}", digest.finalize()))
}

pub(crate) fn preview_assets(bundle: &Path) -> Result<PreviewAssets, String> {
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
    Ok(PreviewAssets {
        compiler,
        sdk: VerifiedSdk(bytes),
        dialect: pinned.composition.compiler_version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Counted<'a> {
        remaining: &'a [u8],
        calls: usize,
    }

    impl Read for Counted<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.calls += 1;
            self.remaining.read(buf)
        }
    }

    #[test]
    fn compiler_reads_are_bounded_and_cover_every_byte_on_each_call() {
        let mut bytes = vec![37; 512 * 1024 + 17];
        let size = bytes.len() as u64;
        let mut reader = Counted {
            remaining: &bytes,
            calls: 0,
        };
        let first = hash_compiler(&mut reader, size).unwrap();
        assert_eq!(first, format!("sha256:{:x}", Sha256::digest(&bytes)));
        assert!(reader.remaining.is_empty());
        assert!(reader.calls <= 10, "too many small reads: {}", reader.calls);
        bytes[512 * 1024] ^= 1;
        assert_ne!(hash_compiler(bytes.as_slice(), size).unwrap(), first);
        let mut oversized = bytes.as_slice();
        assert_eq!(
            hash_compiler(&mut oversized, size - 2).unwrap_err(),
            "preview compiler exceeds identity limit"
        );
        assert_eq!(
            oversized.len(),
            1,
            "read past the first byte over the limit"
        );
    }
}
