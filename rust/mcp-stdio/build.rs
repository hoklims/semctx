use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;

const META_ASSET: &str = "../assets/control-explorer-app.meta";
const HTML_ASSET: &str = "../assets/control-explorer-app.html";

fn main() -> io::Result<()> {
    println!("cargo::rerun-if-changed={META_ASSET}");
    println!("cargo::rerun-if-changed={HTML_ASSET}");

    let raw_meta = fs::read_to_string(META_ASSET)?;
    if raw_meta.contains('\r') {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "control-explorer-app.meta must use LF line endings",
        ));
    }
    let mut uri: Option<&str> = None;
    let mut mime_type: Option<&str> = None;
    for line in raw_meta.lines() {
        let Some((key, value)) = line.split_once('=') else {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "control-explorer-app.meta lines must have key=value format",
            ));
        };
        if value.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("control-explorer-app.meta key {key} must be non-empty"),
            ));
        }
        match key {
            "uri" if uri.is_none() => uri = Some(value),
            "mimeType" if mime_type.is_none() => mime_type = Some(value),
            _ => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("unexpected or duplicate control-explorer-app.meta key: {key}"),
                ));
            }
        }
    }
    let uri = uri.ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidData,
            "control-explorer-app.meta is missing uri",
        )
    })?;
    let mime_type = mime_type.ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidData,
            "control-explorer-app.meta is missing mimeType",
        )
    })?;

    let html = fs::read_to_string(HTML_ASSET)?;
    if html.trim().is_empty() || html.contains('\r') {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "control-explorer-app.html must be non-empty LF HTML",
        ));
    }

    let out = PathBuf::from(
        std::env::var_os("OUT_DIR")
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "Cargo OUT_DIR is missing"))?,
    );
    fs::write(
        out.join("control_explorer.rs"),
        format!(
            "const URI: &str = {uri:?};\nconst MIME_TYPE: &str = {mime_type:?};\nconst HTML: &str = {html:?};\n"
        ),
    )
}
