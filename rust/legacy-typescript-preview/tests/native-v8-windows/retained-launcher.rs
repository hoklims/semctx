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
    let output = worker::observe(
        VerifiedMember {
            path: Path::new(&member),
            length,
            sha256,
        },
        Path::new(&assets),
        Path::new(&root),
        Path::new(&frozen),
        ledger.to_str().ok_or("invalid ledger pin")?,
        input,
    )?;
    io::stdout().lock().write_all(&output.stdout)?;
    io::stderr().lock().write_all(&output.stderr)?;
    std::process::exit(output.status.code().unwrap_or(1))
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    std::process::exit(1);
}
