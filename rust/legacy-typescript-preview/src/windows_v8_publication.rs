#[path = "v8_worker/windows.rs"]
mod worker;

use crate::with_windows_v8_capture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

const ASSETS: [&str; 8] = [
    "builtin-modules.json",
    "compiler.js",
    "crypto.js",
    "fs.js",
    "globals.js",
    "posix.js",
    "runtime-setup.js",
    "win32.js",
];
const MANIFEST_LIMIT: u64 = 1024 * 1024;
const SDK_PIN: &str = "93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc";

pub fn observe_direct_types(
    root: &Path,
    at: &str,
    member: &Path,
    length: u64,
    member_sha256: [u8; 32],
    assets_sha256: [u8; 32],
) -> Result<(Value, [u8; 32]), Box<dyn std::error::Error>> {
    let _directories = worker::member_directories(member)?;
    let parent = member
        .parent()
        .ok_or("missing Windows V8 package directory")?;
    let assets = parent.join("v8-host-assets");
    let frozen = parent.join("v8-inputs");
    let _assets_directory = worker::open(&assets, true)?;
    let _frozen_directory = worker::open(&frozen, true)?;
    let mut hold = Vec::new();
    let mut manifest = String::new();
    for name in ASSETS {
        let file = worker::open(&assets.join(name), false)?;
        let mut bytes = Vec::new();
        (&file).take(MANIFEST_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MANIFEST_LIMIT {
            return Err("oversized Windows V8 host asset".into());
        }
        manifest.push_str(&format!("{:x} {name}\n", Sha256::digest(bytes)));
        hold.push(file);
    }
    if <[u8; 32]>::from(Sha256::digest(manifest.as_bytes())) != assets_sha256 {
        return Err("Windows V8 host asset digest mismatch".into());
    }
    for name in ["analyzer.js", "typescript.js", "sdk.json"] {
        hold.push(worker::open(&frozen.join(name), false)?);
    }
    let sdk = crate::read_frozen_input(&frozen.join("sdk.json"), SDK_PIN)?;
    let profile = format!(
        "{:x}",
        Sha256::digest(include_bytes!(
            "../tests/native-v8-windows/driver/direct-types-profile.json"
        ))
    );
    let result = with_windows_v8_capture(root, &sdk, Some(at), |capture| {
        let source_digest = Sha256::digest(serde_json::to_string(&capture)?.as_bytes()).into();
        let reply = worker::observe(
            worker::VerifiedMember {
                path: member,
                length,
                sha256: member_sha256,
            },
            &assets,
            root,
            &frozen,
            &profile,
            serde_json::to_vec(&json!({"capture":capture}))?,
        )
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                return std::io::Error::other("missing Windows V8 worker member");
            }
            error
        })?;
        if !reply.status.success() {
            return Err("Windows V8 direct-type worker refused observation".into());
        }
        let trace: Value = serde_json::from_slice(&reply.stderr)?;
        if trace["engine"] != "12.4.254.13" || trace["reads"] != json!([]) {
            return Err("unexpected Windows V8 direct-type worker trace".into());
        }
        let rows: Value = serde_json::from_slice(&reply.stdout)?;
        if rows["claimVerdict"] != "direct-types" {
            return Err("Windows V8 did not produce direct-type claims".into());
        }
        Ok((rows, source_digest))
    });
    drop(hold);
    result
}
