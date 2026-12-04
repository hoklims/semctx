use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::PathBuf;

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

    let help_path = "../../apps/cli/src/help.json";
    println!("cargo::rerun-if-changed={help_path}");
    let help: serde_json::Value = serde_json::from_reader(File::open(help_path)?)?;
    let invalid_help = || {
        io::Error::new(
            ErrorKind::InvalidData,
            "CLI help requires a title and a list of text lines",
        )
    };
    let title = help["title"].as_str().ok_or_else(invalid_help)?;
    let lines = help["lines"].as_array().ok_or_else(invalid_help)?;
    let mut text = format!("{title} (v{version})\n");
    for line in lines {
        text.push_str(line.as_str().ok_or_else(invalid_help)?);
        text.push('\n');
    }
    let out = std::env::var_os("OUT_DIR")
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "Cargo OUT_DIR is missing"))?;
    fs::write(PathBuf::from(out).join("cli-help.txt"), text)
}
