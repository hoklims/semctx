use crate::{index_v2_shared, mcp_dispatch::control_explain, readiness};
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    #[cfg(all(
        feature = "handoff-explain-preview",
        any(unix, all(windows, feature = "windows-handoff-explain-preview"))
    ))]
    if let Some(code) = run_handoff_explain(args) {
        return Some(code);
    }
    #[cfg(all(feature = "handoff-explain-preview", feature = "resume-v2-preview"))]
    if let Some(code) = run_resume_handoff(args) {
        return Some(code);
    }
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["control", "explain-why", rest @ ..] = args.positionals() else {
        return None;
    };
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "max-depth" | "max-results"))
    {
        return None;
    }
    let Some(source) = rest.first().filter(|source| !source.is_empty()) else {
        return Some(refuse(
            "usage: semctx control explain-why <qualified-id>",
            None,
        ));
    };
    let mut request = json!({"sourceId": source});
    if !control_explain::valid_arguments(&request) {
        return Some(refuse(
            "explain-why id must be qualified",
            Some(&json!({"sourceId": source})),
        ));
    }
    for (flag, field, minimum, maximum) in [
        ("max-depth", "maxDepth", 0, 100),
        ("max-results", "maxResults", 1, 10_000),
    ] {
        match bounded(args.flag_string(flag), flag, minimum, maximum) {
            Ok(Some(number)) => request[field] = json!(number),
            Ok(None) => (),
            Err(code) => return Some(code),
        }
    }

    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let report = control_explain::report(root, &request)?;
    let output = if args.flag_bool("json") {
        canonical_json(&report).ok()?
    } else {
        let terminal = report["terminalStatus"].as_str()?;
        let count = if report["payload"].is_null() {
            0
        } else {
            report["payload"]["rationaleIds"].as_array()?.len()
        };
        format!("{terminal}: {count} authored rationale(s)")
    };
    println!("{output}");
    Some(0)
}

#[cfg(all(feature = "handoff-explain-preview", feature = "resume-v2-preview"))]
fn run_resume_handoff(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["control", "resume-handoff", rest @ ..] = args.positionals() else {
        return None;
    };
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let [hash] = rest else {
        return Some(refuse(
            "usage: semctx control resume-handoff <capsule-hash>",
            None,
        ));
    };
    let request = json!({
        "schemaVersion": 2,
        "capsuleHash": hash,
    });
    let wrapped = json!({
        "repositoryRoot": "root",
        "request": request,
    });
    if !crate::semantic_slice::resume_v2::valid_arguments(&wrapped) {
        return Some(refuse(
            "capsuleHash must be a sha256 digest",
            Some(&json!({"capsuleHash": hash})),
        ));
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let report = crate::semantic_slice::resume_v2::report(root, &request)?;
    println!("{}", canonical_json(&report).ok()?);
    Some(if report["status"] == "REFUSED" { 3 } else { 0 })
}

#[cfg(all(
    feature = "handoff-explain-preview",
    any(unix, all(windows, feature = "windows-handoff-explain-preview"))
))]
fn run_handoff_explain(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["control", "handoff", "explain"] = args.positionals() else {
        return None;
    };
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "hash" | "root" | "json"))
    {
        return None;
    }
    let Some(hash) = args.flag_string("hash").filter(|hash| !hash.is_empty()) else {
        return Some(refuse(
            "usage: semctx control handoff explain --hash <sha256>",
            None,
        ));
    };
    let request = json!({
        "schemaVersion": 1,
        "capsuleHash": hash,
    });
    let wrapped = json!({
        "repositoryRoot": "root",
        "request": request,
    });
    if !crate::semantic_slice::handoff_explain::valid_arguments(&wrapped) {
        return Some(refuse(
            "capsuleHash must be a sha256 digest",
            Some(&json!({"capsuleHash": hash})),
        ));
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let report = crate::semantic_slice::handoff_explain::report(root, &request)?;
    println!("{}", canonical_json(&report).ok()?);
    Some(if report["status"] == "REFUSED" { 2 } else { 0 })
}

pub(crate) fn bounded(
    raw: Option<&str>,
    flag: &str,
    minimum: u64,
    maximum: u64,
) -> Result<Option<u64>, i32> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    integer(raw)
        .filter(|number| (minimum..=maximum).contains(number))
        .map(Some)
        .ok_or_else(|| {
            refuse(
                &format!("--{flag} must be an integer between {minimum} and {maximum}"),
                Some(&json!({"value": raw})),
            )
        })
}

pub(crate) fn refuse(message: &str, details: Option<&Value>) -> i32 {
    control_error("INVALID_TASK_INPUT", message, details, 1)
}

pub(crate) fn control_error(code: &str, message: &str, details: Option<&Value>, exit: i32) -> i32 {
    let color = index_v2_shared::color_enabled();
    let label = index_v2_shared::paint("ERROR", 31, color);
    eprintln!("{label} [{code}] {message}");
    if let Some(details) = details {
        println!(
            "{}",
            index_v2_shared::paint(&format!("{details:#}"), 2, color)
        );
    }
    exit
}

fn integer(raw: &str) -> Option<u64> {
    let raw = raw.trim_matches(|c| {
        matches!(c, '\t'..='\r' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
    });
    let bases = match raw.as_bytes() {
        [b'0', b'x' | b'X', ..] => Some(16),
        [b'0', b'o' | b'O', ..] => Some(8),
        [b'0', b'b' | b'B', ..] => Some(2),
        _ => None,
    };
    if let Some(radix) = bases {
        let digits = &raw[2..];
        if !digits.chars().all(|digit| digit.is_digit(radix)) {
            return None;
        }
        return u64::from_str_radix(digits, radix).ok();
    }
    let number: f64 = if raw.is_empty() {
        0.0
    } else {
        raw.parse().ok()?
    };
    (number.fract() == 0.0 && (0.0..=10_000.0).contains(&number)).then_some(number as u64)
}
