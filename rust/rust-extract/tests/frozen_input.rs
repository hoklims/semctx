#[path = "../src/frozen_input.rs"]
mod frozen_input;

use frozen_input::{GRAMMAR, frozen_grammar};
use std::fs;
use std::io;
use std::path::Path;

#[test]
fn accepts_the_repository_grammar_and_refuses_changed_bytes() -> io::Result<()> {
    let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/rust-analyzer/vendor");
    let bytes = frozen_grammar(&vendor)?;
    let staged = tempfile::tempdir()?;
    let path = staged.path().join(GRAMMAR);
    let mut changed = bytes.clone();
    changed[8] ^= 1;
    fs::write(&path, changed)?;
    assert_eq!(
        frozen_grammar(staged.path()).unwrap_err().to_string(),
        "pinned Rust producer digest mismatch"
    );
    fs::write(path, &bytes)?;
    assert_eq!(frozen_grammar(staged.path())?, bytes);
    Ok(())
}

#[test]
fn refuses_missing_or_oversized_grammar_files() -> io::Result<()> {
    let staged = tempfile::tempdir()?;
    assert_eq!(
        frozen_grammar(staged.path()).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    fs::File::create(staged.path().join(GRAMMAR))?.set_len(2 * 1024 * 1024 + 1)?;
    assert_eq!(
        frozen_grammar(staged.path()).unwrap_err().to_string(),
        "invalid Rust producer input"
    );
    Ok(())
}
