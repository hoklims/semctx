#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_legacy_ts_observe::RetainedFlatDependencies;
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "macos-closed-v8-worker"
    ))]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--observe")
    {
        return observe();
    }
    let [_, root]: [std::ffi::OsString; 2] = std::env::args_os()
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "expected repository root")?;
    let capture = RetainedFlatDependencies::capture(std::path::Path::new(&root))?;
    let overlay = capture.overlay()?;
    capture.revalidate()?;
    println!(
        "{}",
        serde_json::json!({"ledgerSha256": capture.ledger_digest(), "overlay": overlay})
    );
    Ok(())
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn main() {
    panic!("requires Darwin ARM64");
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    feature = "macos-closed-v8-worker"
))]
fn observe() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_legacy_ts_observe::{
        ClosedDarwinWorker, RetainedFlatDependencies, suspended_worker_exit_stderr,
    };
    use std::{fs, io, path::Path};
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
    let args: Vec<_> = std::env::args().skip(2).collect();
    let [root, worker, size, hash, cdhash, frozen, source, output] = args.as_slice() else {
        return Err(
            "expected root, member, length, SHA-256, CDHash, assets, source and output".into(),
        );
    };
    let worker = ClosedDarwinWorker::from_package_pins(
        Path::new(worker),
        size.parse()?,
        digest(hash)?,
        digest(cdhash)?,
    )?;
    let capture = RetainedFlatDependencies::capture(Path::new(root))?;
    let source = serde_json::from_slice(&fs::read(source)?)?;
    let output = Path::new(output);
    let [request, stdout, stderr] = match capture.observe_darwin(&worker, Path::new(frozen), source)
    {
        Ok(report) => report,
        Err(error) => {
            if let Some(stderr) = error
                .downcast_ref::<io::Error>()
                .and_then(suspended_worker_exit_stderr)
            {
                fs::create_dir(output)?;
                fs::write(output.join("worker.stderr"), stderr)?;
            }
            return Err(error);
        }
    };
    fs::create_dir(output)?;
    for (name, bytes) in [
        ("request.json", request),
        ("worker.stdout", stdout),
        ("worker.stderr", stderr),
    ] {
        fs::write(output.join(name), bytes)?;
    }
    Ok(())
}
