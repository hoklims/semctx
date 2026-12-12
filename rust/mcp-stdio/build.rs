use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;

const SOURCE: &str = "../../packages/mcp-server/src/control-explorer-app.ts";

fn main() -> io::Result<()> {
    println!("cargo::rerun-if-changed={SOURCE}");
    let source = fs::read_to_string(SOURCE)?.replace("\r\n", "\n");
    let uri = source_literal(&source, "CONTROL_EXPLORER_RESOURCE_URI", '"')?;
    let mime_type = source_literal(&source, "CONTROL_EXPLORER_RESOURCE_MIME", '"')?;
    let html = source_literal(&source, "CONTROL_EXPLORER_HTML", '`')?;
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

fn source_literal<'a>(source: &'a str, name: &str, delimiter: char) -> io::Result<&'a str> {
    let declaration = format!("export const {name} =");
    source
        .split_once(&declaration)
        .and_then(|(_, value)| value.trim_start().strip_prefix(delimiter))
        .and_then(|value| value.split_once(delimiter))
        .filter(|(value, end)| {
            end.trim_start().starts_with(';') && !value.contains('\\') && !value.contains("${")
        })
        .map(|(value, _)| value)
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, format!("invalid {name} literal")))
}
