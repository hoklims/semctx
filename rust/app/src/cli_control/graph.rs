use crate::{mcp_dispatch::control_graph, readiness};
use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use serde_json::Value;
use std::ffi::OsString;
use std::path::Path;

pub(crate) fn run(args: &[OsString]) -> Option<String> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    if args.positionals() != ["control", "graph"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if !args.flags().iter().any(|(name, _)| *name == "root") => Path::new("."),
        _ => return None,
    };
    if !readiness::ordinary_path(root) {
        return None;
    }
    let report = control_graph::descriptive_report(root)?;
    if args.flag_bool("json") {
        canonical_json(&report).ok()
    } else {
        render_text(&report)
    }
}

fn render_text(report: &Value) -> Option<String> {
    let terminal = report["terminalStatus"].as_str();
    if terminal == Some("refused") || report["payload"].is_null() {
        let status = terminal.unwrap_or("refused");
        let reason_codes: Vec<&str> = report["reasonCodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|code| !code.is_empty())
            .collect();
        let freshness_reasons: Vec<&str> = report["freshness"]["reasons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|reason| !reason.is_empty())
            .collect();
        let detail = match (reason_codes.is_empty(), freshness_reasons.is_empty()) {
            (false, false) => format!(
                "{} ({})",
                reason_codes.join(", "),
                freshness_reasons.join(", ")
            ),
            (false, true) => reason_codes.join(", "),
            (true, false) => freshness_reasons.join(", "),
            (true, true) => report["readinessError"]
                .as_str()
                .filter(|err| !err.is_empty())
                .unwrap_or("control graph unavailable")
                .to_owned(),
        };
        return Some(format!("{status}: {detail}"));
    }
    let count = report["payload"]["nodes"].as_array()?.len();
    Some(format!("{count} coordinate(s)"))
}

#[cfg(test)]
mod tests {
    use super::render_text;
    use serde_json::json;

    #[test]
    fn renders_coordinate_count_when_graph_succeeds() {
        let report = json!({
            "terminalStatus": "success",
            "reasonCodes": [],
            "payload": { "nodes": [{"id": "repo:a"}, {"id": "repo:b"}] }
        });
        assert_eq!(render_text(&report).as_deref(), Some("2 coordinate(s)"));

        let empty = json!({
            "terminalStatus": "success",
            "reasonCodes": [],
            "payload": { "nodes": [] }
        });
        assert_eq!(render_text(&empty).as_deref(), Some("0 coordinate(s)"));
    }

    #[test]
    fn renders_explicit_refusal_instead_of_zero_coordinates() {
        let uninitialized = json!({
            "terminalStatus": "refused",
            "reasonCodes": ["INDEX_STALE"],
            "freshness": { "verdict": "UNSEALED", "reasons": ["REPOSITORY_NOT_INITIALIZED"] },
            "payload": null
        });
        assert_eq!(
            render_text(&uninitialized).as_deref(),
            Some("refused: INDEX_STALE (REPOSITORY_NOT_INITIALIZED)")
        );

        let unbound = json!({
            "terminalStatus": "refused",
            "reasonCodes": ["ATTESTATION_UNBOUND"],
            "freshness": { "verdict": "FRESH", "reasons": [] },
            "payload": null
        });
        assert_eq!(
            render_text(&unbound).as_deref(),
            Some("refused: ATTESTATION_UNBOUND")
        );

        let readiness_error = json!({
            "readinessError": "STORE_WAL_ACTIVE",
            "payload": null
        });
        assert_eq!(
            render_text(&readiness_error).as_deref(),
            Some("refused: STORE_WAL_ACTIVE")
        );

        let fallback = json!({
            "terminalStatus": "refused",
            "reasonCodes": [],
            "freshness": { "verdict": "STALE", "reasons": [] },
            "payload": null
        });
        assert_eq!(
            render_text(&fallback).as_deref(),
            Some("refused: control graph unavailable")
        );
    }
}
