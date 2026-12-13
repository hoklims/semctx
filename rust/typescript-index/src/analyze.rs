use crate::{CapturedSources, capture_typescript_sources, project_ordinary_value};
use serde_json::Value;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: u64 = 32 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

fn await_compiler(
    child: &mut Child,
    output: &File,
    diagnostic: &File,
    output_limit: u64,
) -> Result<ExitStatus, String> {
    let started = Instant::now();
    let outcome = loop {
        let within_limit = |file: &File| {
            file.metadata()
                .is_ok_and(|metadata| metadata.len() <= output_limit)
        };
        if !within_limit(output) || !within_limit(diagnostic) {
            break Err("native compiler exceeded the output limit".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Err(error) => break Err(format!("unable to wait for native compiler: {error}")),
            Ok(None) if started.elapsed() >= TIMEOUT => {
                break Err("native compiler timed out".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    outcome
}

pub fn analyze_typescript_root(
    root: &Path,
    case_sensitive: bool,
    compiler: &Path,
    sdk: &Path,
) -> Result<Value, String> {
    let (_, batch) = observe_typescript(root, case_sensitive, compiler, sdk)?;
    project_ordinary_value(&batch)
}

pub(crate) fn observe_typescript(
    root: &Path,
    case_sensitive: bool,
    compiler: &Path,
    sdk: &Path,
) -> Result<(CapturedSources, Value), String> {
    let captured = capture_typescript_sources(root, case_sensitive)?;
    let batch = run_compiler(compiler, captured.root(), "--batch", &captured, Some(sdk))?;
    if captured != capture_typescript_sources(root, case_sensitive)? {
        return Err("repository changed during native analysis".into());
    }
    Ok((captured, batch))
}

pub(crate) fn run_compiler(
    compiler: &Path,
    root: &Path,
    mode: &str,
    descriptor: &impl serde::Serialize,
    sdk: Option<&Path>,
) -> Result<Value, String> {
    let compiler = compiler
        .canonicalize()
        .map_err(|error| format!("native compiler unavailable: {error}"))?;
    let sdk = sdk
        .map(Path::canonicalize)
        .transpose()
        .map_err(|error| format!("compiler SDK unavailable: {error}"))?;
    let temporary = tempfile::tempdir().map_err(|error| error.to_string())?;
    let request = temporary.path().join("sources.json");
    let file = File::create(&request).map_err(|error| error.to_string())?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer(&mut writer, descriptor).map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())?;
    drop(writer);
    let mut output = tempfile::tempfile().map_err(|error| error.to_string())?;
    let mut diagnostic = tempfile::tempfile().map_err(|error| error.to_string())?;
    let mut process = Command::new(compiler)
        .arg(mode)
        .arg(&request)
        .args(sdk)
        .current_dir(root)
        .env("GOPORT_LIB_PARSE_SNAPSHOT", "0")
        .env("GOPORT_LIB_SNAPSHOT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::from(
            output.try_clone().map_err(|error| error.to_string())?,
        ))
        .stderr(Stdio::from(
            diagnostic.try_clone().map_err(|error| error.to_string())?,
        ))
        .spawn()
        .map_err(|error| format!("unable to start native compiler: {error}"))?;
    let output_limit = if mode == "--partial-index" {
        128 * 1024 * 1024
    } else if mode == "--discover-partial-rust" {
        48 * 1024 * 1024
    } else {
        OUTPUT_LIMIT
    };
    let status = await_compiler(&mut process, &output, &diagnostic, output_limit)?;
    if !status.success()
        || diagnostic
            .metadata()
            .map_err(|error| error.to_string())?
            .len()
            != 0
    {
        diagnostic.rewind().map_err(|error| error.to_string())?;
        let mut detail = Vec::new();
        diagnostic
            .take(4096)
            .read_to_end(&mut detail)
            .map_err(|error| error.to_string())?;
        return Err(format!(
            "native compiler refused ({status}): {}",
            String::from_utf8_lossy(&detail).trim()
        ));
    }
    if output.metadata().map_err(|error| error.to_string())?.len() > output_limit {
        return Err("native compiler exceeded the output limit".into());
    }
    output.rewind().map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    output
        .take(output_limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > output_limit {
        return Err("native compiler exceeded the output limit".into());
    }
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}
