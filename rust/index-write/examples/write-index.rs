use semctx_index_write::{IndexSnapshot, write_fresh_index};
use std::error::Error;
use std::io;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let destination = std::env::args_os()
        .nth(1)
        .ok_or("missing new SQLite destination")?;
    let snapshot: IndexSnapshot = serde_json::from_reader(io::stdin().lock())?;
    write_fresh_index(&PathBuf::from(destination), &snapshot)
}
