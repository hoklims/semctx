#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use semctx_legacy_ts_observe::RetainedFlatDependencies;
    use std::{fs, io::Read, path::Path};

    let args: Vec<_> = std::env::args().skip(1).collect();
    let [root, worker, size, hash, frozen, source, output] = args.as_slice() else {
        return Err("expected root, member, length, SHA-256, assets, source and output".into());
    };
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("invalid worker hash".into());
    }
    let mut sha = [0; 32];
    for (index, byte) in sha.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hash[index * 2..index * 2 + 2], 16)?;
    }
    let capture = RetainedFlatDependencies::capture(Path::new(root))?;
    let mut source_bytes = Vec::new();
    const SOURCE_LIMIT: u64 = 17 * 1024 * 1024;
    fs::File::open(source)?
        .take(SOURCE_LIMIT + 1)
        .read_to_end(&mut source_bytes)?;
    if source_bytes.len() as u64 > SOURCE_LIMIT {
        return Err("diagnostic source projection exceeds byte bound".into());
    }
    let source = serde_json::from_slice(&source_bytes)?;
    let [request, stdout, stderr] = capture.observe_linux_x64(
        Path::new(worker),
        size.parse()?,
        sha,
        Path::new(frozen),
        source,
    )?;
    let output = Path::new(output);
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

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() {
    panic!("requires Linux x64");
}
