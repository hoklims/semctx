use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

const MAX_SIZE: u64 = 12 * 1024 * 1024;

pub fn read_frozen_input(path: &Path, expected: &str) -> io::Result<Vec<u8>> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("missing pinned producer filename"))?
        .to_string_lossy();
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_SIZE {
        return Err(io::Error::other(format!(
            "invalid pinned producer file: {name}"
        )));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_SIZE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err(io::Error::other(format!(
            "invalid pinned producer file: {name}"
        )));
    }
    if format!("{:x}", Sha256::digest(&bytes)) != expected {
        return Err(io::Error::other(format!(
            "pinned producer digest mismatch: {name}"
        )));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{MAX_SIZE, read_frozen_input};
    use std::fs::{File, write};
    use std::io;

    const BUILTIN_MODULES: &[u8] = include_bytes!("../assets/builtin-modules.json");
    const BUILTIN_DIGEST: &str = "5d49be9b2ab634e06f487955de5ae9fbcbcba3ee2e887deb5a13d90f50b7698a";

    #[test]
    fn exact_asset_bytes_are_admitted_and_modified_bytes_are_refused() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("builtin-modules.json");
        write(&path, BUILTIN_MODULES)?;
        assert_eq!(read_frozen_input(&path, BUILTIN_DIGEST)?, BUILTIN_MODULES);
        let mut modified = BUILTIN_MODULES.to_vec();
        modified.push(b' ');
        write(&path, modified)?;
        let error = read_frozen_input(&path, BUILTIN_DIGEST).unwrap_err();
        assert_eq!(
            error.to_string(),
            "pinned producer digest mismatch: builtin-modules.json"
        );
        Ok(())
    }

    #[test]
    fn oversized_asset_is_refused() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("sdk.json");
        File::create(&path)?.set_len(MAX_SIZE + 1)?;
        let error = read_frozen_input(&path, BUILTIN_DIGEST).unwrap_err();
        assert_eq!(error.to_string(), "invalid pinned producer file: sdk.json");
        Ok(())
    }
}
