use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;

fn main() -> io::Result<()> {
    let source_path = "../../packages/repository-store/src/schema.ts";
    println!("cargo::rerun-if-changed={source_path}");
    let source = fs::read_to_string(source_path)?;
    let invalid_schema = || {
        io::Error::new(
            ErrorKind::InvalidData,
            "repository-store schema declaration is invalid",
        )
    };
    let version = source
        .lines()
        .find_map(|line| line.strip_prefix("export const SCHEMA_VERSION = "))
        .and_then(|line| line.strip_suffix(';'))
        .filter(|value| value.parse::<u32>().is_ok())
        .ok_or_else(invalid_schema)?;
    let sql = source
        .split_once("export const SCHEMA_SQL = `")
        .and_then(|(_, body)| body.split_once("`;").map(|(sql, _)| sql))
        .filter(|sql| !sql.contains(['`', '\\']) && !sql.contains("${"))
        .ok_or_else(invalid_schema)?;
    println!("cargo::rustc-env=SEMCTX_SCHEMA_VERSION={version}");
    let output = std::env::var_os("OUT_DIR")
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "Cargo OUT_DIR is missing"))?;
    fs::write(PathBuf::from(output).join("schema.sql"), sql)
}
