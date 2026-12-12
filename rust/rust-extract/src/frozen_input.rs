use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub const GRAMMAR: &str = "tree-sitter-rust.wasm";
const MAX_SIZE: u64 = 2 * 1024 * 1024;

pub fn frozen_grammar(directory: &Path) -> io::Result<Vec<u8>> {
    let (digest, name) = include_str!("../producer-inputs")
        .trim_end()
        .split_once(' ')
        .filter(|(_, name)| *name == GRAMMAR)
        .ok_or_else(|| io::Error::other("invalid Rust producer input manifest"))?;
    let path = directory.join(name);
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_SIZE {
        return Err(io::Error::other("invalid Rust producer input"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_SIZE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err(io::Error::other("invalid Rust producer input"));
    }
    if format!("{:x}", Sha256::digest(&bytes)) != digest {
        return Err(io::Error::other("pinned Rust producer digest mismatch"));
    }
    Ok(bytes)
}
