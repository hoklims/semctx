use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{FileType, Mode, OFlags, fstat, openat};
use rustix::io::Errno;
use semctx_cli_args::parse_args;
use semctx_config_projection::{ConfigProjection, project_config};
use semctx_index_snapshot::{ReadinessError, check_checkpointed_index_ready};
use serde_json::{Value, json};

use crate::{
    anchored_local_read::{open_nofollow_directory_chain, same_node},
    control_explain_cli::{control_error, refuse},
    index_read, readiness, report_output,
};

const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);
const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|token| token.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["support"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "output"))
    {
        return None;
    }
    let has = |name| args.flags().iter().any(|(flag, _)| *flag == name);
    let output = match args.flag_string("output") {
        None if has("output") => {
            return Some(refuse("--output requires a new local file path", None));
        }
        Some(path) if path.is_empty() => return None,
        output => output,
    };
    let root = Path::new(if has("root") {
        args.flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))?
    } else {
        "."
    });
    if !readiness::ordinary_path(root) {
        return None;
    }
    let root = std::path::absolute(root).ok()?;
    let anchors = open_nofollow_directory_chain(&root).ok()?;
    let anchored_root = anchors.last()?;
    let config_bytes = observe_config(anchored_root).ok()?;
    let workspace = match config_bytes.as_deref() {
        None => section("unknown", &["WORKSPACE_NOT_INITIALIZED"]),
        Some(bytes) => {
            let source = String::from_utf8_lossy(bytes);
            match serde_json::from_str::<Value>(&source) {
                Ok(config)
                    if matches!(
                        config.get("version").and_then(Value::as_f64),
                        Some(1.0 | 2.0)
                    ) =>
                {
                    let ConfigProjection::Parsed(_) = project_config(&source) else {
                        return None;
                    };
                    section("healthy", &[])
                }
                Err(_) if serde_json::from_str::<&serde_json::value::RawValue>(&source).is_ok() => {
                    return None;
                }
                _ => section("blocked", &["CONFIG_INVALID"]),
            }
        }
    };
    let index = match check_checkpointed_index_ready(&root) {
        Err(ReadinessError::ConfigNotFound | ReadinessError::RepoNotIndexed) => {
            section("unknown", &["INDEX_ABSENT"])
        }
        Err(error) if error.index_health_is_unavailable(&root) => {
            section("unknown", &["HEALTH_CHECK_UNAVAILABLE"])
        }
        Ok(()) => project_index(&index_read::mcp_index_health(&root)?)?,
        Err(_) => return None,
    };
    let current_anchors = open_nofollow_directory_chain(&root).ok()?;
    if !same_node(
        &fstat(anchored_root).ok()?,
        &fstat(current_anchors.last()?).ok()?,
    ) || observe_config(anchored_root).ok()? != config_bytes
    {
        return None;
    }
    let observed = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return None,
    };
    let report = json!({
        "schemaVersion": 2, "kind": "support_report", "observedAt": observed,
        "semctxVersion": env!("SEMCTX_CLI_VERSION"), "runtime": "native", "platform": platform, "arch": arch,
        "workspace": workspace, "index": index,
    });
    let serialized = format!("{report:#}\n");
    if let Some(output) = output {
        let path = report_output::absolute(Path::new(output)).ok()?;
        let path_text = path.to_str()?;
        match report_output::create(&path, serialized.as_bytes()) {
            Ok(()) => (),
            Err(report_output::OutputError::Linked(linked)) => {
                return Some(control_error(
                    "IO_ERROR",
                    &format!(
                        "refusing to write through an existing symlink: {}",
                        linked.display()
                    ),
                    Some(&json!({"path": path_text})),
                    1,
                ));
            }
            Err(report_output::OutputError::Io(error))
                if error.kind() == io::ErrorKind::AlreadyExists =>
            {
                return Some(control_error(
                    "IO_ERROR",
                    &format!("refusing to overwrite an existing file: {}", path.display()),
                    Some(&json!({"path": path_text})),
                    1,
                ));
            }
            Err(report_output::OutputError::Io(error))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                eprintln!(
                    "{} Error: ENOENT: no such file or directory, open '{}'",
                    index_read::paint("ERROR", 31, index_read::color_enabled()),
                    path.display()
                );
                return Some(1);
            }
            Err(report_output::OutputError::Io(error)) => {
                return Some(control_error(
                    "IO_ERROR",
                    &format!("failed to write support report: {error}"),
                    None,
                    1,
                ));
            }
        }
    }
    print!("{serialized}");
    Some(0)
}

fn observe_config(root: &OwnedFd) -> io::Result<Option<Vec<u8>>> {
    let workspace = match openat(
        root,
        ".semctx",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(workspace) => workspace,
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let config = match openat(
        &workspace,
        "config.json",
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(config) => config,
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let status = fstat(&config)?;
    if FileType::from_raw_mode(status.st_mode) != FileType::RegularFile || status.st_nlink != 1 {
        return Err(io::Error::other("expected an ordinary configuration file"));
    }
    let mut bytes = Vec::new();
    File::from(config)
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(io::Error::other("configuration exceeds capture limit"));
    }
    Ok(Some(bytes))
}

fn section(status: &str, reasons: &[&str]) -> Value {
    json!({"status": status, "reasons": reasons})
}

fn project_index(health: &Value) -> Option<Value> {
    let binding = health["binding"]["status"].as_str()?;
    if binding == "absent" {
        return Some(section("unknown", &["INDEX_ABSENT"]));
    }
    let freshness = health["freshness"]["verdict"].as_str()?;
    let coverage = health["coverage"]["status"].as_str()?;
    let mut reasons = Vec::new();
    if binding == "invalid" {
        reasons.push("INDEX_BINDING_INVALID");
    }
    match freshness {
        "UNSEALED" => reasons.push("FRESHNESS_UNSEALED"),
        "STALE" => reasons.push("FRESHNESS_STALE"),
        _ => (),
    }
    match coverage {
        "partial" => reasons.push("INDEX_COVERAGE_PARTIAL"),
        "insufficient" => reasons.push("INDEX_COVERAGE_INSUFFICIENT"),
        _ => (),
    }
    let status = match (
        binding,
        health["freshness"]["canRunHighRiskControl"].as_bool()?,
        coverage,
    ) {
        ("valid", true, "complete") => "healthy",
        ("valid", true, "partial") => "degraded",
        _ => "blocked",
    };
    Some(section(status, &reasons))
}
