use semctx_canonical::canonical_json;
use semctx_typescript_index::{
    analyze_typescript_preview, analyze_typescript_preview_snapshot, analyze_typescript_root,
    capture_typescript_sources, project_ordinary_facts,
};
use std::ffi::OsStr;
use std::io;
use std::path::Path;

fn case_sensitive(mode: &OsStr) -> Result<bool, String> {
    match mode.to_str() {
        Some("case-sensitive") => Ok(true),
        Some("case-insensitive") => Ok(false),
        _ => Err("expected explicit compiler case mode".into()),
    }
}

fn main() -> Result<(), String> {
    let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    let facts = match arguments.as_slice() {
        [] => project_ordinary_facts(io::stdin().lock())?,
        [command, case_mode, root] if command == "capture" => {
            let captured = capture_typescript_sources(Path::new(root), case_sensitive(case_mode)?)?;
            serde_json::to_value(captured).map_err(|error| error.to_string())?
        }
        [command, case_mode, root, compiler, sdk] if command == "analyze" => analyze_typescript_root(
            Path::new(root),
            case_sensitive(case_mode)?,
            Path::new(compiler),
            Path::new(sdk),
        )?,
        [command, case_mode, root] if command == "analyze-preview" || command == "analyze-preview-snapshot" => {
            let executable = std::env::current_exe()
                .and_then(|path| path.canonicalize())
                .map_err(|error| error.to_string())?;
            let bundle = executable.parent().ok_or("preview directory unavailable")?;
            let analyze = if command == "analyze-preview" {
                analyze_typescript_preview
            } else {
                analyze_typescript_preview_snapshot
            };
            analyze(Path::new(root), case_sensitive(case_mode)?, bundle)?
        }
        _ => return Err("expected stdin fact batch, capture CASE_MODE ROOT, analyze CASE_MODE ROOT COMPILER SDK, analyze-preview CASE_MODE ROOT, or analyze-preview-snapshot CASE_MODE ROOT".into()),
    };
    println!("{}", canonical_json(&facts)?);
    Ok(())
}
