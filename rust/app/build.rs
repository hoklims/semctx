use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::PathBuf;

fn required_string<'a>(
    versions: &'a serde_json::Value,
    section: &str,
    field: &str,
) -> io::Result<&'a str> {
    let value = versions[section][field].as_str().ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("product-versions.json requires string {section}.{field}"),
        )
    })?;
    if value.is_empty() || value.contains(['\r', '\n']) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "product-versions.json {section}.{field} must be a non-empty single-line string"
            ),
        ));
    }
    Ok(value)
}

fn main() -> io::Result<()> {
    let manifest = "../assets/product-versions.json";
    println!("cargo::rerun-if-changed={manifest}");
    let versions: serde_json::Value = serde_json::from_reader(File::open(manifest)?)?;
    if versions["schemaVersion"].as_u64() != Some(1) {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "product-versions.json must declare schemaVersion == 1",
        ));
    }
    let version = required_string(&versions, "cli", "version")?;
    println!("cargo::rustc-env=SEMCTX_CLI_VERSION={version}");
    println!(
        "cargo::rustc-env=SEMCTX_APP_SERVICES_NAME={}",
        required_string(&versions, "appServices", "name")?
    );
    println!(
        "cargo::rustc-env=SEMCTX_APP_SERVICES_VERSION={}",
        required_string(&versions, "appServices", "version")?
    );
    println!(
        "cargo::rustc-env=SEMCTX_MCP_SERVER_VERSION={}",
        required_string(&versions, "mcpServer", "version")?
    );
    println!(
        "cargo::rustc-env=SEMCTX_TS_ANALYZER_NAME={}",
        required_string(&versions, "tsAnalyzer", "name")?
    );
    println!(
        "cargo::rustc-env=SEMCTX_TS_ANALYZER_VERSION={}",
        required_string(&versions, "tsAnalyzer", "version")?
    );
    println!(
        "cargo::rustc-env=SEMCTX_TS_ANALYZER_TYPESCRIPT_VERSION={}",
        required_string(&versions, "tsAnalyzer", "typescriptVersion")?
    );
    println!(
        "cargo::rustc-env=SEMCTX_PYTHON_ANALYZER_NAME={}",
        required_string(&versions, "pythonAnalyzer", "name")?
    );
    println!(
        "cargo::rustc-env=SEMCTX_PYTHON_ANALYZER_VERSION={}",
        required_string(&versions, "pythonAnalyzer", "version")?
    );

    let help_path = "../assets/cli-help.json";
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
