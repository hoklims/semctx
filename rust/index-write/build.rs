use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;

const VERSION_ASSET: &str = "../assets/repository-store-schema-version.txt";
const SQL_ASSET: &str = "../assets/repository-store-schema.sql";

fn main() -> io::Result<()> {
    println!("cargo::rerun-if-changed={VERSION_ASSET}");
    println!("cargo::rerun-if-changed={SQL_ASSET}");

    let raw_version = fs::read_to_string(VERSION_ASSET)?;
    if raw_version.contains('\r') {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "repository-store schema version asset must use LF line endings",
        ));
    }
    let version = raw_version.trim_end_matches('\n');
    if version.is_empty() || version.contains('\n') || version.parse::<u32>().is_err() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "repository-store schema version asset must be a positive decimal integer",
        ));
    }

    let sql = fs::read_to_string(SQL_ASSET)?;
    if sql.trim().is_empty() || sql.contains('\r') {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "repository-store schema SQL asset must be non-empty LF SQL",
        ));
    }

    println!("cargo::rustc-env=SEMCTX_SCHEMA_VERSION={version}");
    let output = std::env::var_os("OUT_DIR")
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "Cargo OUT_DIR is missing"))?;
    fs::write(PathBuf::from(output).join("schema.sql"), sql)
}
