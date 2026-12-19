use std::fmt::Write as _;

use semctx_canonical::canonical_json;
use serde_json::Value;

use crate::index_v2_shared::{color_enabled, paint};

pub(crate) fn health_exit_code(health: &Value) -> Option<i32> {
    Some(match health["coverage"]["status"].as_str()? {
        "complete" => 0,
        "partial" => 2,
        _ => 3,
    })
}

pub(crate) fn render_status(
    status: &Value,
    as_json: bool,
) -> Option<(String, Option<String>, i32)> {
    let exit = if status["canRunHighRiskControl"] == true {
        0
    } else {
        3
    };
    let warning = status_warning(status);
    let rendered = if as_json {
        canonical_json(status).ok()?
    } else {
        render_status_text(status)?
    };
    Some((rendered, warning, exit))
}

pub(crate) fn status_warning(status: &Value) -> Option<String> {
    status["reasons"]
        .as_array()?
        .iter()
        .any(|reason| reason == "SEMANTIC_LIFECYCLE_INVALID")
        .then(|| {
            let prefix = paint("WARN", 33, color_enabled());
            format!(
                "{prefix} Run semctx semantic check; for EVIDENCE_BASELINE_STALE, recover with semctx index --record."
            )
        })
}

fn reason_text(reasons: &Value, limit: usize) -> Option<String> {
    Some(
        reasons
            .as_array()?
            .iter()
            .take(limit)
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?
            .join(", "),
    )
}

pub(crate) fn render_status_text(report: &Value) -> Option<String> {
    let mut output = report["verdict"].as_str()?.to_owned();
    let reasons = reason_text(&report["reasons"], usize::MAX)?;
    if !reasons.is_empty() {
        write!(output, ": {reasons}").ok()?;
    }
    for entry in report["explanation"].as_array()? {
        write!(
            output,
            "\n  {}: {}",
            entry["code"].as_str()?,
            entry["detail"].as_str()?
        )
        .ok()?;
        if let Some(remedy) = entry["remedy"].as_str() {
            write!(output, " (remedy: {remedy})").ok()?;
        }
    }
    Some(output)
}

pub(crate) fn render_health_text(report: &Value, color: bool) -> Option<String> {
    let binding = report["binding"]["status"].as_str()?;
    let freshness = report["freshness"]["verdict"].as_str()?;
    let capable = if report["freshness"]["canRunHighRiskControl"].as_bool()? {
        "yes"
    } else {
        "no"
    };
    let coverage = &report["coverage"];
    let coverage_status = coverage["status"].as_str()?;
    let diagnostics = report["workspace"]["diagnostics"]
        .as_array()
        .map_or(0, Vec::len);
    let top = |reasons: &Value| -> Option<String> {
        let reasons = reason_text(reasons, 5)?;
        Some(if reasons.is_empty() {
            "none".to_owned()
        } else {
            reasons
        })
    };
    Some(format!(
        "\n{}\n  binding              {binding}\n  freshness            {freshness} (high-risk capable: {capable})\n  coverage             {coverage_status} ({}/{} selected, {} excluded)\n  outcomes             analyzed {}, disabled {}, unsupported {}, failed {}\n  workspace diagnostics {diagnostics}\n  top coverage reasons {}\n  top freshness reasons {}",
        paint("Index health", 1, color),
        coverage["selected"],
        coverage["candidates"],
        coverage["excluded"],
        coverage["analyzed"],
        coverage["disabled"],
        coverage["unsupported"],
        coverage["failed"],
        top(&report["reasonSummary"])?,
        top(&report["freshness"]["reasons"])?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn health_exit_code_maps_coverage_status() {
        assert_eq!(
            health_exit_code(&json!({"coverage": {"status": "complete"}})),
            Some(0)
        );
        assert_eq!(
            health_exit_code(&json!({"coverage": {"status": "partial"}})),
            Some(2)
        );
        assert_eq!(
            health_exit_code(&json!({"coverage": {"status": "insufficient"}})),
            Some(3)
        );
        assert_eq!(health_exit_code(&json!({})), None);
    }

    #[test]
    fn render_status_and_warning_characterization() {
        let fresh = json!({
            "verdict": "FRESH",
            "canRunHighRiskControl": true,
            "reasons": [],
            "explanation": [],
        });
        let (rendered, warning, exit) = render_status(&fresh, false).unwrap();
        assert_eq!(rendered, "FRESH");
        assert!(warning.is_none());
        assert_eq!(exit, 0);

        let stale = json!({
            "verdict": "UNSEALED",
            "canRunHighRiskControl": false,
            "reasons": ["SEMANTIC_LIFECYCLE_INVALID"],
            "explanation": [{
                "code": "EVIDENCE_BASELINE_STALE",
                "detail": "stale baseline",
                "remedy": "semctx index --record",
            }],
        });
        let (text, warning, exit) = render_status(&stale, false).unwrap();
        assert!(text.starts_with("UNSEALED: SEMANTIC_LIFECYCLE_INVALID\n"));
        assert!(
            text.contains(
                "EVIDENCE_BASELINE_STALE: stale baseline (remedy: semctx index --record)"
            )
        );
        assert!(warning.unwrap().contains("EVIDENCE_BASELINE_STALE"));
        assert_eq!(exit, 3);
    }

    #[test]
    fn render_health_text_formats_plain_and_colored_headings() {
        let report = json!({
            "binding": {"status": "valid"},
            "freshness": {"verdict": "FRESH", "canRunHighRiskControl": true, "reasons": []},
            "coverage": {
                "status": "partial",
                "selected": 1,
                "candidates": 2,
                "excluded": 1,
                "analyzed": 1,
                "disabled": 0,
                "unsupported": 0,
                "failed": 0,
            },
            "workspace": {"diagnostics": []},
            "reasonSummary": ["NEGATIVE_COMPLETENESS_MISSING"],
        });
        let plain = render_health_text(&report, false).unwrap();
        assert!(plain.contains("\nIndex health\n"));
        assert!(plain.contains("freshness            FRESH (high-risk capable: yes)"));
        assert!(plain.contains("coverage             partial (1/2 selected, 1 excluded)"));
        assert!(plain.contains("top freshness reasons none"));

        let colored = render_health_text(&report, true).unwrap();
        assert!(colored.contains("\x1b[1mIndex health\x1b[0m"));
    }
}
