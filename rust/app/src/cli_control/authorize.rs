use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

use crate::{
    control_explain_cli::{control_error, refuse},
    readiness,
};

const QUERY_LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Transition,
    Step,
    Deletion,
}

impl Kind {
    fn from_subcommand(sub: &str) -> Option<Self> {
        match sub {
            "authorize-transition" => Some(Self::Transition),
            "authorize-step" => Some(Self::Step),
            "authorize-deletion" => Some(Self::Deletion),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Transition => "transition",
            Self::Step => "step",
            Self::Deletion => "deletion",
        }
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let [control, sub] = args.positionals() else {
        return None;
    };
    if *control != "control" {
        return None;
    }
    let kind = Kind::from_subcommand(sub)?;
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "input" | "json"))
    {
        return None;
    }
    if !evaluator_available(kind) {
        return None;
    }
    let Some(input) = args.flag_string("input").filter(|v| !v.is_empty()) else {
        return Some(refuse("--input is required", None));
    };
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !args.flags().iter().any(|(name, _)| *name == "root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let root = std::path::absolute(root).ok()?;
    let query_path = resolve_input_path(&root, Path::new(input));
    let query = match read_query_object(&query_path, kind) {
        Ok(value) => value,
        Err(code) => return Some(code),
    };
    let report = evaluate(&root, kind, &query)?;
    let output = render(&report, args.flag_bool("json"))?;
    println!("{output}");
    Some(0)
}

fn evaluator_available(kind: Kind) -> bool {
    match kind {
        Kind::Transition => cfg!(any(
            all(unix, feature = "unix-mcp-transition-authorization-proof"),
            all(
                windows,
                feature = "windows-mcp-transition-authorization-proof"
            )
        )),
        Kind::Step => cfg!(any(
            all(unix, feature = "unix-mcp-step-authorization-proof"),
            all(windows, feature = "windows-mcp-step-authorization-proof")
        )),
        Kind::Deletion => cfg!(any(
            all(unix, feature = "unix-mcp-deletion-authorization-proof"),
            all(
                windows,
                feature = "windows-mcp-deletion-authorization-proof"
            )
        )),
    }
}

fn resolve_input_path(root: &Path, input: &Path) -> PathBuf {
    if input.is_absolute() {
        input.to_path_buf()
    } else {
        root.join(input)
    }
}

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[cfg(unix)]
fn open_regular_query_file(path: &Path, label: &str, display: &str) -> Result<File, i32> {
    use rustix::fs::{Mode, OFlags, open};
    use rustix::io::Errno;

    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| match error {
        Errno::NOENT => control_error(
            "IO_ERROR",
            &format!("{label} authorization query file does not exist"),
            Some(&json!({"path": display})),
            1,
        ),
        Errno::LOOP | Errno::ISDIR => refuse(
            &format!("{label} authorization query must be a regular file"),
            Some(&json!({"path": display})),
        ),
        _ => control_error(
            "IO_ERROR",
            &format!("unable to open {label} authorization query file"),
            Some(&json!({"path": display})),
            1,
        ),
    })?;
    let file = File::from(fd);
    let opened_meta = file.metadata().map_err(|_| {
        control_error(
            "IO_ERROR",
            &format!("unable to inspect {label} authorization query file"),
            Some(&json!({"path": display})),
            1,
        )
    })?;
    if !opened_meta.is_file() {
        return Err(refuse(
            &format!("{label} authorization query must be a regular file"),
            Some(&json!({"path": display})),
        ));
    }
    if opened_meta.len() > QUERY_LIMIT {
        return Err(refuse(
            &format!("{label} authorization query exceeds size limit"),
            Some(&json!({"path": display})),
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_regular_query_file(path: &Path, label: &str, display: &str) -> Result<File, i32> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(control_error(
                "IO_ERROR",
                &format!("{label} authorization query file does not exist"),
                Some(&json!({"path": display})),
                1,
            ));
        }
        Err(_) => {
            return Err(control_error(
                "IO_ERROR",
                &format!("unable to read {label} authorization query file"),
                Some(&json!({"path": display})),
                1,
            ));
        }
    };
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(refuse(
            &format!("{label} authorization query must be a regular file"),
            Some(&json!({"path": display})),
        ));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| {
            control_error(
                "IO_ERROR",
                &format!("unable to open {label} authorization query file"),
                Some(&json!({"path": display})),
                1,
            )
        })?;
    let opened_meta = file.metadata().map_err(|_| {
        control_error(
            "IO_ERROR",
            &format!("unable to inspect {label} authorization query file"),
            Some(&json!({"path": display})),
            1,
        )
    })?;
    if !opened_meta.is_file() || (opened_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(refuse(
            &format!("{label} authorization query must be a regular file"),
            Some(&json!({"path": display})),
        ));
    }
    if opened_meta.len() > QUERY_LIMIT {
        return Err(refuse(
            &format!("{label} authorization query exceeds size limit"),
            Some(&json!({"path": display})),
        ));
    }
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_regular_query_file(path: &Path, label: &str, display: &str) -> Result<File, i32> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| {
        control_error(
            "IO_ERROR",
            &format!("unable to read {label} authorization query file"),
            Some(&json!({"path": display})),
            1,
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(refuse(
            &format!("{label} authorization query must be a regular file"),
            Some(&json!({"path": display})),
        ));
    }
    if meta.len() > QUERY_LIMIT {
        return Err(refuse(
            &format!("{label} authorization query exceeds size limit"),
            Some(&json!({"path": display})),
        ));
    }
    File::open(path).map_err(|_| {
        control_error(
            "IO_ERROR",
            &format!("unable to open {label} authorization query file"),
            Some(&json!({"path": display})),
            1,
        )
    })
}

fn read_query_object(path: &Path, kind: Kind) -> Result<Value, i32> {
    let display = path.to_string_lossy();
    let label = kind.label();
    let file = open_regular_query_file(path, label, &display)?;
    let mut bytes = Vec::new();
    file.take(QUERY_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| {
            control_error(
                "IO_ERROR",
                &format!("unable to read {label} authorization query file"),
                Some(&json!({"path": display})),
                1,
            )
        })?;
    if bytes.len() as u64 > QUERY_LIMIT {
        return Err(refuse(
            &format!("{label} authorization query exceeds size limit"),
            Some(&json!({"path": display})),
        ));
    }
    let mut value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        refuse(
            &format!("{label} authorization query file is not valid JSON"),
            Some(&json!({"path": display, "cause": error.to_string()})),
        )
    })?;
    let Some(object) = value.as_object_mut() else {
        return Err(refuse(
            &format!("{label} authorization query must be a JSON object"),
            Some(&json!({"path": display})),
        ));
    };
    object.shift_remove("attestations");
    if object.get("attestationRequests").is_none_or(Value::is_null) {
        object.insert("attestationRequests".to_owned(), json!([]));
    }
    Ok(value)
}

fn evaluate(root: &Path, kind: Kind, query: &Value) -> Option<Value> {
    match kind {
        Kind::Transition => {
            #[cfg(any(
                all(unix, feature = "unix-mcp-transition-authorization-proof"),
                all(windows, feature = "windows-mcp-transition-authorization-proof")
            ))]
            {
                crate::mcp_dispatch::control_authorize_transition::report(root, query)
            }
            #[cfg(not(any(
                all(unix, feature = "unix-mcp-transition-authorization-proof"),
                all(windows, feature = "windows-mcp-transition-authorization-proof")
            )))]
            {
                let _ = (root, query);
                None
            }
        }
        Kind::Step => {
            #[cfg(any(
                all(unix, feature = "unix-mcp-step-authorization-proof"),
                all(windows, feature = "windows-mcp-step-authorization-proof")
            ))]
            {
                crate::mcp_dispatch::control_authorize_step::report(root, query)
            }
            #[cfg(not(any(
                all(unix, feature = "unix-mcp-step-authorization-proof"),
                all(windows, feature = "windows-mcp-step-authorization-proof")
            )))]
            {
                let _ = (root, query);
                None
            }
        }
        Kind::Deletion => {
            #[cfg(any(
                all(unix, feature = "unix-mcp-deletion-authorization-proof"),
                all(windows, feature = "windows-mcp-deletion-authorization-proof")
            ))]
            {
                crate::mcp_dispatch::control_authorize_deletion::report(root, query)
            }
            #[cfg(not(any(
                all(unix, feature = "unix-mcp-deletion-authorization-proof"),
                all(windows, feature = "windows-mcp-deletion-authorization-proof")
            )))]
            {
                let _ = (root, query);
                None
            }
        }
    }
}

fn render(report: &Value, as_json: bool) -> Option<String> {
    if as_json {
        return canonical_json(report).ok();
    }
    let status = report["terminalStatus"].as_str()?;
    let decision = report["payload"]["decision"].as_str().unwrap_or("REFUSED");
    Some(format!("{status}: {decision}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_missing_attestation_requests_and_rejects_non_objects() {
        let dir = tempfile::tempdir().unwrap();
        let valid = dir.path().join("query.json");
        std::fs::write(&valid, r#"{"subject":"change.demo","attestations":[]}"#).unwrap();
        let parsed = read_query_object(&valid, Kind::Transition).unwrap();
        assert_eq!(parsed["subject"], "change.demo");
        assert!(parsed.get("attestations").is_none());
        assert_eq!(parsed["attestationRequests"], json!([]));

        let null_requests = dir.path().join("null_requests.json");
        std::fs::write(
            &null_requests,
            r#"{"subject":"change.demo","attestationRequests":null}"#,
        )
        .unwrap();
        let parsed_null = read_query_object(&null_requests, Kind::Step).unwrap();
        assert_eq!(parsed_null["attestationRequests"], json!([]));

        let array = dir.path().join("array.json");
        std::fs::write(&array, "[]").unwrap();
        assert_eq!(read_query_object(&array, Kind::Step).unwrap_err(), 1);

        let broken = dir.path().join("broken.json");
        std::fs::write(&broken, "{").unwrap();
        assert_eq!(read_query_object(&broken, Kind::Deletion).unwrap_err(), 1);

        let missing = dir.path().join("missing.json");
        assert_eq!(
            read_query_object(&missing, Kind::Transition).unwrap_err(),
            1
        );
    }

    #[test]
    fn renders_canonical_json_and_text_decision_summary() {
        let report = json!({
            "terminalStatus": "success",
            "payload": { "decision": "DENY" }
        });
        assert_eq!(render(&report, false).as_deref(), Some("success: DENY"));
        assert_eq!(
            render(&report, true).as_deref(),
            Some(r#"{"payload":{"decision":"DENY"},"terminalStatus":"success"}"#)
        );

        let refused = json!({
            "terminalStatus": "refused",
            "payload": null
        });
        assert_eq!(render(&refused, false).as_deref(), Some("refused: REFUSED"));
    }

    #[test]
    fn refuses_oversized_or_directory_query_input() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            read_query_object(dir.path(), Kind::Transition).unwrap_err(),
            1
        );

        let oversized = dir.path().join("huge.json");
        std::fs::write(&oversized, vec![b' '; (QUERY_LIMIT + 1) as usize]).unwrap();
        assert_eq!(
            read_query_object(&oversized, Kind::Deletion).unwrap_err(),
            1
        );
    }
}
