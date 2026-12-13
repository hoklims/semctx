//! Private native replacement for the CLI's two-request analysis protocol.
use std::io::{self, BufWriter, Read, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const LIMIT: u64 = 32 * 1024 * 1024;
    let exe = std::env::current_exe()?.canonicalize()?;
    let mut bytes = Vec::new();
    io::stdin().lock().take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err("preview input exceeds limit".into());
    }
    let input = serde_json::from_slice(&bytes)?;
    let response = semctx_typescript_index::preview_protocol(
        &input,
        exe.parent().ok_or("missing bundle directory")?,
    )?;
    let mut stdout = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut stdout, &response)?;
    stdout.flush()?;
    Ok(())
}
