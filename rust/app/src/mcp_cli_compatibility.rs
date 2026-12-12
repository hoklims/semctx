use std::ffi::OsStr;
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PROBE_OUTPUT: usize = 64 * 1024;

pub(crate) fn report() -> Option<Value> {
    let package: Value =
        serde_json::from_str(include_str!("../../../packages/mcp-server/package.json")).ok()?;
    let required = package["version"].as_str()?;
    let (_, observation) = observe();
    project(required, observation)
}

#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) fn doctor_report(required: &str) -> Option<Value> {
    let (path, observation) = observe();
    let path = match path.as_ref() {
        Some(path) => Some(path.to_str()?),
        None => None,
    };
    let report = project(required, observation)?;
    Some(json!({
        "found": report["found"], "path": path,
        "version": report["version"], "requiredVersion": report["requiredVersion"],
        "compatible": report["compatible"], "reason": report["reason"],
        "upgradeCommand": report["upgradeCommand"],
    }))
}

fn project(required: &str, observation: Value) -> Option<Value> {
    crate::mcp_read_only::project_cli_compatibility(&json!({
        "requiredVersion": required,
        "observation": observation
    }))
}

fn observe() -> (Option<PathBuf>, Value) {
    match std::env::var_os("PATH").as_deref().map(find_cli) {
        Some(Ok(Some(path))) => {
            let result = observe_version(&path);
            (Some(path), result)
        }
        Some(Err(_)) => (None, json!({"kind":"lookup_failed"})),
        _ => (None, json!({"kind":"not_found"})),
    }
}

fn observe_version(path: &std::path::Path) -> Value {
    let mut command = Command::new(path);
    command.arg("--version");
    match semctx_git_observation::command_output(&mut command, PROBE_TIMEOUT, MAX_PROBE_OUTPUT + 1)
    {
        Ok(output) => json!({
            "kind":"execution",
            "timedOut":false,
            "exitCode":output.status.code(),
            "stdout":String::from_utf8_lossy(&output.stdout)
        }),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            json!({"kind":"execution","timedOut":true,"exitCode":null,"stdout":""})
        }
        Err(_) => json!({"kind":"probe_failed"}),
    }
}

#[cfg(unix)]
fn find_cli(path: &OsStr) -> io::Result<Option<PathBuf>> {
    use rustix::fs::{Access, access};

    for directory in std::env::split_paths(path).filter(|path| path.is_absolute()) {
        let candidate = directory.join("semctx");
        if candidate.is_file() && access(&candidate, Access::EXEC_OK).is_ok() {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

#[cfg(windows)]
fn find_cli(path: &OsStr) -> io::Result<Option<PathBuf>> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let units: Vec<_> = path.encode_wide().collect();
    let directories: Vec<PathBuf> = units
        .split(|unit| *unit == u16::from(b';'))
        .filter(|part| !part.is_empty())
        .map(|part| PathBuf::from(OsString::from_wide(part)))
        .filter(|directory| directory.is_absolute())
        .collect();
    for names in [
        &["semctx.exe", "semctx.cmd", "semctx.bat"][..],
        &["semctx.com"][..],
    ] {
        for directory in &directories {
            for name in names {
                let candidate = directory.join(name);
                if candidate.is_file() {
                    return Ok(Some(candidate));
                }
            }
        }
    }
    Ok(None)
}
