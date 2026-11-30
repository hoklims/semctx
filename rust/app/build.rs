use std::fs::File;
use std::io::{self, ErrorKind};

fn main() -> io::Result<()> {
    let manifest = "../../apps/cli/package.json";
    println!("cargo::rerun-if-changed={manifest}");
    let package: serde_json::Value = serde_json::from_reader(File::open(manifest)?)?;
    let version = package["version"].as_str().ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidData,
            "CLI package version must be a string",
        )
    })?;
    println!("cargo::rustc-env=SEMCTX_CLI_VERSION={version}");
    Ok(())
}
