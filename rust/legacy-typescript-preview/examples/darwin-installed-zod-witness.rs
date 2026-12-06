#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_legacy_ts_observe::{
        ClosedDarwinWorker, observation::with_installed_zod_darwin_v8_witness,
    };
    use std::{fs, path::Path};

    fn digest<const N: usize>(value: &str) -> Result<[u8; N], Box<dyn std::error::Error>> {
        if value.len() != N * 2 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("invalid signed worker digest".into());
        }
        let mut bytes = [0; N];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&value[2 * index..2 * index + 2], 16)?;
        }
        Ok(bytes)
    }

    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let [
        root,
        at,
        worker,
        length,
        sha,
        cdhash,
        frozen,
        ledger,
        output,
    ] = arguments.as_slice()
    else {
        return Err("expected root, time, worker, length, SHA-256, CDHash, assets, ledger and evidence directory".into());
    };
    let worker = ClosedDarwinWorker::from_package_pins(
        Path::new(worker),
        length.parse()?,
        digest(sha)?,
        digest(cdhash)?,
    )?;
    let (request, stdout, stderr) = with_installed_zod_darwin_v8_witness(
        Path::new(root),
        at,
        &worker,
        Path::new(frozen),
        &fs::read_to_string(ledger)?,
        |request, stdout, stderr| Ok((request.to_vec(), stdout.to_vec(), stderr.to_vec())),
    )?;
    let output = Path::new(output);
    fs::create_dir(output)?;
    fs::write(output.join("request.json"), request)?;
    fs::write(output.join("worker.stdout"), stdout)?;
    fs::write(output.join("worker.stderr"), stderr)?;
    Ok(())
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn main() {
    panic!("requires Darwin ARM64");
}
