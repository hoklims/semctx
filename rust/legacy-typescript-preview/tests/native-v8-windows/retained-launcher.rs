#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "../../src/v8_worker/windows.rs"]
mod worker;

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        ffi::OsString,
        io::{self, Read, Write},
        path::Path,
    };
    use worker::{REQUEST_LIMIT, VerifiedMember};

    let [member, length, digest, assets, root, frozen, ledger]: [OsString; 7] = std::env::args_os()
        .skip(1)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "expected retained observation parameters")?;
    let length = length.to_str().ok_or("invalid member length")?.parse()?;
    let digest = digest
        .to_str()
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or("invalid digest")?;
    let mut sha256 = [0; 32];
    for (offset, item) in sha256.iter_mut().enumerate() {
        *item = u8::from_str_radix(&digest[offset * 2..offset * 2 + 2], 16)?;
    }
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take(REQUEST_LIMIT as u64 + 1)
        .read_to_end(&mut input)?;
    let physical = std::env::var_os("SEMCTX_WINDOWS_PHYSICAL_FLAT").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    let coverage = std::env::var_os("SEMCTX_WINDOWS_PHYSICAL_FLAT_TEST_COVERAGE").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    if coverage && !physical {
        return Err("Windows V8 test coverage requires physical flat capture".into());
    }
    let run = |input| {
        worker::observe(
            VerifiedMember {
                path: Path::new(&member),
                length,
                sha256,
            },
            Path::new(&assets),
            Path::new(&root),
            Path::new(&frozen),
            ledger
                .to_str()
                .ok_or_else(|| io::Error::other("invalid ledger pin"))?,
            input,
        )
    };
    #[cfg(feature = "windows-v8-capture-witness")]
    let direct_types_pin = {
        use sha2::{Digest, Sha256};
        format!(
            "{:x}",
            Sha256::digest(include_bytes!("driver/direct-types-profile.json"))
        )
    };
    #[cfg(feature = "windows-v8-capture-witness")]
    let output = if physical {
        use sha2::{Digest, Sha256};
        if input.len() > REQUEST_LIMIT {
            return Err("fixture input too large".into());
        }
        let metadata = std::str::from_utf8(&input)?;
        if ledger != format!("{:x}", Sha256::digest(&input)).as_str() {
            return Err("wrong physical dependency metadata pin".into());
        }
        let sdk = semctx_legacy_ts_observe::read_frozen_input(
            &Path::new(&frozen).join("sdk.json"),
            "93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc",
        )?;
        semctx_legacy_ts_observe::with_windows_v8_physical_flat_capture(
            Path::new(&root),
            &sdk,
            metadata,
            |mut request| {
                if coverage {
                    request["physicalFlatTestCoverage"] = serde_json::Value::Bool(true);
                }
                let request = serde_json::to_vec(&request)?;
                let request_digest = format!("{:x}", Sha256::digest(&request));
                let output = run(request)?;
                if output.status.success() {
                    let trace: serde_json::Value = serde_json::from_slice(&output.stderr)?;
                    let receipt = &trace["windowsPhysicalFlatReadObservation"];
                    let stdout_digest = format!("{:x}", Sha256::digest(&output.stdout));
                    if receipt["requestSha256"].as_str() != Some(request_digest.as_str())
                        || receipt["stdoutSha256"].as_str() != Some(stdout_digest.as_str())
                        || !receipt["probes"].is_array()
                    {
                        return Err("unbound Windows physical dependency trace".into());
                    }
                    if coverage {
                        let proof = &trace["flatTestCoverageProof"];
                        if proof["requestSha256"] != request_digest
                            || proof["stdoutSha256"] != stdout_digest
                            || proof["ledgerSha256"].as_str() != ledger.to_str()
                            || proof["verdict"] != "direct-types-with-zero-test-coverage"
                        {
                            return Err("unbound Windows physical dependency coverage proof".into());
                        }
                    }
                }
                Ok(output)
            },
        )?
    } else if ledger == direct_types_pin.as_str() {
        if !input.is_empty() {
            return Err("direct-type diagnostic requires Rust-owned capture".into());
        }
        let sdk = semctx_legacy_ts_observe::read_frozen_input(
            &Path::new(&frozen).join("sdk.json"),
            "93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc",
        )?;
        semctx_legacy_ts_observe::with_windows_v8_capture(
            Path::new(&root),
            &sdk,
            Some("2026-12-03T14:51:28.238Z"),
            |capture| {
                Ok(run(serde_json::to_vec(
                    &serde_json::json!({"capture":capture}),
                )?)?)
            },
        )?
    } else if std::env::var_os("SEMCTX_WINDOWS_CAPTURE_DTO").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        if input.len() > REQUEST_LIMIT {
            return Err("fixture input too large".into());
        }
        let mut oracle: serde_json::Value = serde_json::from_slice(&input)?;
        let sdk = semctx_legacy_ts_observe::read_frozen_input(
            &Path::new(&frozen).join("sdk.json"),
            "93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc",
        )?;
        semctx_legacy_ts_observe::with_windows_v8_capture(
            Path::new(&root),
            &sdk,
            None,
            |mut capture| {
                let metadata: serde_json::Value = serde_json::from_str(
                    oracle["overlay"]["metadata"]
                        .as_str()
                        .ok_or("missing archive metadata")?,
                )?;
                let inventory = metadata["files"]
                    .as_object()
                    .ok_or("missing archive files")?;
                capture["retainedDependencyInventory"] = serde_json::json!({
                    "files": inventory.keys().collect::<Vec<_>>(), "dirs": metadata["directories"]
                });
                let paths = oracle["capture"]["repositoryInventory"]
                    .as_array_mut()
                    .ok_or("missing oracle inventory")?;
                paths.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
                let paths = capture["repositoryInventory"]
                    .as_array_mut()
                    .ok_or("missing Rust inventory")?;
                paths.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
                let sources = oracle["capture"]["files"]
                    .as_array_mut()
                    .ok_or("missing oracle sources")?;
                sources.sort_by(|left, right| {
                    left["relPath"].as_str().cmp(&right["relPath"].as_str())
                });
                if capture != oracle["capture"] {
                    let expected = oracle["capture"]
                        .as_object()
                        .ok_or("missing oracle capture")?;
                    let difference = expected
                        .iter()
                        .find(|(key, value)| capture[*key] != **value)
                        .map(|(key, _)| key.as_str())
                        .unwrap_or("additional field");
                    return Err(
                        format!("Rust capture differs from Python oracle: {difference}").into(),
                    );
                }
                oracle["capture"] = capture;
                Ok(run(serde_json::to_vec(&oracle)?)?)
            },
        )?
    } else {
        run(input)?
    };
    #[cfg(not(feature = "windows-v8-capture-witness"))]
    let output = run(input)?;
    io::stdout().lock().write_all(&output.stdout)?;
    io::stderr().lock().write_all(&output.stderr)?;
    std::process::exit(output.status.code().unwrap_or(1))
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    std::process::exit(1);
}
