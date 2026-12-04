#![forbid(unsafe_code)]

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

const MAX_BYTES: usize = 240 * 1024;
const INPUT_MESSAGE: &str = "Index health requires an allowed section and an integer limit from 1 to 100; cursor and limit require section.";
const CURSOR_MESSAGE: &str = "Index health cursor is malformed or does not match the requested section. Start a new page request without a cursor.";
const OVERSIZED_MESSAGE: &str = "Index health response exceeds the byte limit.";

enum ProjectionFailure {
    Public {
        code: &'static str,
        message: &'static str,
        details: Value,
    },
    InvalidReport,
    InvalidCanonicalValue(String),
}

type Projected<T> = Result<T, ProjectionFailure>;

fn failure(code: &'static str, message: &'static str, details: Value) -> ProjectionFailure {
    ProjectionFailure::Public {
        code,
        message,
        details,
    }
}

fn malformed_cursor() -> ProjectionFailure {
    failure("INDEX_HEALTH_CURSOR_INVALID", CURSOR_MESSAGE, json!({}))
}

fn ensure_bounded(value: &Value) -> Projected<()> {
    if canonical_json(value)?.len() > MAX_BYTES {
        return Err(failure(
            "INDEX_HEALTH_RESPONSE_TOO_LARGE",
            OVERSIZED_MESSAGE,
            json!({"maximumBytes": MAX_BYTES}),
        ));
    }
    Ok(())
}

struct Request<'a> {
    section: Option<&'a str>,
    cursor: Option<&'a str>,
    limit: usize,
}

fn parse_request(input: &Value) -> Projected<Request<'_>> {
    let invalid = || failure("INVALID_TASK_INPUT", INPUT_MESSAGE, json!({}));
    let request = input.as_object().ok_or_else(invalid)?;
    let field = |key| request.get(key);
    let section = field("section")
        .map(|value| {
            value
                .as_str()
                .filter(|section| {
                    matches!(
                        *section,
                        "candidates"
                            | "capabilities"
                            | "evaluations"
                            | "workspace_nodes"
                            | "workspace_edges"
                            | "workspace_candidates"
                            | "workspace_diagnostics"
                    )
                })
                .ok_or_else(invalid)
        })
        .transpose()?;
    let cursor = field("cursor")
        .map(|value| value.as_str().ok_or_else(invalid))
        .transpose()?;
    let limit = field("limit")
        .map(|value| {
            value
                .as_f64()
                .filter(|value| value.fract() == 0.0 && (1.0..=100.0).contains(value))
                .map(|value| value as usize)
                .ok_or_else(invalid)
        })
        .transpose()?;
    if section.is_none() && (cursor.is_some() || limit.is_some()) {
        return Err(invalid());
    }
    Ok(Request {
        section,
        cursor,
        limit: limit.unwrap_or(20),
    })
}

fn get_array(value: &Value) -> Projected<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or(ProjectionFailure::InvalidReport)
}

fn unique(values: &[Value]) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    values
        .iter()
        .filter(|value| seen.insert(*value))
        .cloned()
        .collect()
}

fn summarize(report: &Value) -> Projected<Value> {
    let binding = &report["binding"];
    let mut freshness = report["freshness"].clone();
    let coverage = &report["coverage"];
    let status = match (
        binding["status"].as_str(),
        freshness["canRunHighRiskControl"].as_bool(),
        coverage["status"].as_str(),
    ) {
        (Some("valid"), Some(true), Some("complete")) => "healthy",
        (Some("valid"), Some(true), Some("partial")) => "degraded",
        _ => "blocked",
    };
    let distinct_reasons = unique(get_array(&freshness["reasons"])?);
    freshness["reasons"] = json!(distinct_reasons);

    let evaluation = &report["evaluations"];
    let decisions = get_array(&evaluation["decisions"])?;
    let mut counts = [0; 4];
    for decision in decisions {
        let index = match decision["outcome"].as_str() {
            Some("PASS") => 0,
            Some("UNKNOWN") => 1,
            Some("INSUFFICIENT_ANALYSIS") => 2,
            Some("POLICY_DENIED") => 3,
            _ => return Err(ProjectionFailure::InvalidReport),
        };
        counts[index] += 1;
    }
    let mut evaluations =
        json!({"reasonSummary": unique(get_array(&evaluation["reasonSummary"])?)});
    if let Some(primary) = evaluation.get("primaryReason") {
        evaluations["primaryReason"] = primary.clone();
    }
    evaluations["outcomeCounts"] = json!({
        "PASS": counts[0], "UNKNOWN": counts[1], "INSUFFICIENT_ANALYSIS": counts[2], "POLICY_DENIED": counts[3],
    });
    let workspace = report
        .get("workspace")
        .ok_or(ProjectionFailure::InvalidReport)?;
    let workspace_details = if workspace.is_null() {
        Value::Null
    } else {
        json!({
            "repositoryId": workspace["repositoryId"],
            "nodes": get_array(&workspace["nodes"])?.len(),
            "edges": get_array(&workspace["edges"])?.len(),
            "candidates": get_array(&workspace["candidates"])?.len(),
            "diagnostics": get_array(&workspace["diagnostics"])?.len(),
        })
    };
    Ok(json!({
        "schemaVersion": 2,
        "kind": "index_health",
        "status": status,
        "capturedAt": report["capturedAt"],
        "binding": binding,
        "freshness": freshness,
        "coverage": coverage,
        "reasonSummary": unique(get_array(&report["reasonSummary"])?),
        "evaluations": evaluations,
        "details": {
            "candidates": get_array(&report["candidates"])?.len(),
            "capabilities": get_array(&report["capabilities"])?.len(),
            "evaluations": decisions.len(),
            "workspace": workspace_details,
        },
        "page": null,
    }))
}

fn cursor_token(digest: &str, section: &str, offset: usize) -> String {
    URL_SAFE_NO_PAD.encode(
        json!({
            "offset": offset, "reportDigest": digest, "schemaVersion": 1, "section": section,
        })
        .to_string(),
    )
}

fn decode_cursor(token: &str, section: &str, digest: &str, total: usize) -> Projected<usize> {
    if token.is_empty()
        || token.len() > 1024
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(malformed_cursor());
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| malformed_cursor())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| malformed_cursor())?;
    let token_digest = value["reportDigest"]
        .as_str()
        .filter(|value| {
            value.strip_prefix("sha256:").is_some_and(|hex| {
                hex.len() == 64
                    && hex
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
        })
        .ok_or_else(malformed_cursor)?;
    let offset = value["offset"]
        .as_u64()
        .filter(|offset| (1..=9_007_199_254_740_991).contains(offset))
        .and_then(|offset| usize::try_from(offset).ok())
        .ok_or_else(malformed_cursor)?;
    if cursor_token(token_digest, section, offset) != token {
        return Err(malformed_cursor());
    }
    if token_digest != digest {
        return Err(failure(
            "INDEX_HEALTH_CURSOR_STALE",
            "Index health changed since this cursor was issued. Start a new page request without a cursor.",
            json!({}),
        ));
    }
    if offset >= total {
        return Err(failure(
            "INDEX_HEALTH_CURSOR_INVALID",
            "Index health cursor offset is outside the requested section. Start a new page request without a cursor.",
            json!({}),
        ));
    }
    Ok(offset)
}

fn items_for_section<'a>(report: &'a Value, section: &str) -> Projected<&'a [Value]> {
    if let Some(key) = section.strip_prefix("workspace_") {
        let workspace = &report["workspace"];
        if workspace.is_null() {
            return Ok(&[]);
        }
        return get_array(&workspace[key]);
    }
    if section == "evaluations" {
        return get_array(&report["evaluations"]["decisions"]);
    }
    get_array(&report[section])
}

fn project(report: &Value, input: &Value) -> Projected<Value> {
    let request = parse_request(input)?;
    let mut view = summarize(report)?;
    ensure_bounded(&view)?;
    let Some(section) = request.section else {
        return Ok(view);
    };
    let items = items_for_section(report, section)?;
    let total = items.len();
    let digest = digest_canonical(report).map_err(ProjectionFailure::InvalidCanonicalValue)?;
    let offset = request
        .cursor
        .map(|token| decode_cursor(token, section, &digest, total))
        .transpose()?
        .unwrap_or(0);
    let metadata = |returned: usize| {
        json!({
            "section": section,
            "total": total,
            "offset": offset,
            "returned": returned,
            "nextCursor": (offset + returned < total).then(|| cursor_token(&digest, section, offset + returned)),
            "items": [],
        })
    };
    let without_page = canonical_json(&view)?.len() - 4;
    let mut item_bytes = 0;
    let mut returned = 0;
    for item in items.iter().skip(offset).take(request.limit) {
        let count = returned + 1;
        item_bytes += canonical_json(item)?.len();
        if without_page + canonical_json(&metadata(count))?.len() + item_bytes + returned
            > MAX_BYTES
        {
            if returned == 0 {
                return Err(failure(
                    "INDEX_HEALTH_RESPONSE_TOO_LARGE",
                    "One index health detail item exceeds the response byte limit and cannot be paginated. Inspect the full report with the CLI.",
                    json!({"section": section, "offset": offset, "maximumBytes": MAX_BYTES}),
                ));
            }
            break;
        }
        returned = count;
    }
    let mut page = metadata(returned);
    page["items"] = json!(&items[offset..offset + returned]);
    view["page"] = page;
    ensure_bounded(&view)?;
    Ok(view)
}

pub fn project_index_health_data(report: Value, request: Value) -> Result<Value, String> {
    match project(&report, &request) {
        Ok(value) => Ok(json!({"report": value})),
        Err(ProjectionFailure::Public {
            code,
            message,
            details,
        }) => Ok(json!({
            "error": {"name": "SemctxError", "code": code, "message": message, "details": details}
        })),
        Err(ProjectionFailure::InvalidReport) => {
            Err("TypeError: invalid index health report".to_owned())
        }
        Err(ProjectionFailure::InvalidCanonicalValue(message)) => Err(message),
    }
}

fn canonical_json(value: &Value) -> Projected<String> {
    semctx_canonical::canonical_json(value).map_err(ProjectionFailure::InvalidCanonicalValue)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_options_before_requiring_a_report() -> Result<(), String> {
        let projected = project_index_health_data(json!(null), json!({"limit": 0}))?;
        assert_eq!(projected["error"]["code"], "INVALID_TASK_INPUT");
        Ok(())
    }
}
