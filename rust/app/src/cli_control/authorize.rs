use std::ffi::OsString;
use std::path::Path;

use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

use super::input_file::{read_json_object, resolve_input_path};
use crate::{control_explain_cli::refuse, readiness};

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
            Self::Transition => "transition authorization query",
            Self::Step => "step authorization query",
            Self::Deletion => "deletion authorization query",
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

fn read_query_object(path: &Path, kind: Kind) -> Result<Value, i32> {
    let mut value = read_json_object(path, kind.label())?;
    let object = value.as_object_mut().expect("verified JSON object");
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
    use super::super::input_file::INPUT_LIMIT;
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
        std::fs::write(&oversized, vec![b' '; (INPUT_LIMIT + 1) as usize]).unwrap();
        assert_eq!(
            read_query_object(&oversized, Kind::Deletion).unwrap_err(),
            1
        );
    }
}
