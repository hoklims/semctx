#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_legacy_ts_observe::{
        ClosedDarwinWorker, observation::observe_flat_workspace_darwin,
    };
    use std::{fs, path::Path};

    fn digest<const N: usize>(text: &str) -> Result<[u8; N], Box<dyn std::error::Error>> {
        if text.len() != 2 * N || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("invalid worker hash".into());
        }
        let mut bytes = [0; N];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)?;
        }
        Ok(bytes)
    }

    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let [root, worker, size, hash, cdhash, frozen, output] = arguments.as_slice() else {
        return Err("expected root, member, length, SHA-256, CDHash, assets and output".into());
    };
    let worker = ClosedDarwinWorker::from_package_pins(
        Path::new(worker),
        size.parse()?,
        digest(hash)?,
        digest(cdhash)?,
    )?;
    let observed = observe_flat_workspace_darwin(
        Path::new(root),
        "2026-12-03T14:51:28.238Z",
        &worker,
        Path::new(frozen),
    )?;
    observed.revalidate_local()?;
    let (stdout, stderr) = observed.output();
    let output = Path::new(output);
    fs::create_dir(output)?;
    fs::write(output.join("worker.stdout"), stdout)?;
    fs::write(output.join("worker.stderr"), stderr)?;
    Ok(())
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn main() {
    panic!("requires Darwin ARM64");
}
