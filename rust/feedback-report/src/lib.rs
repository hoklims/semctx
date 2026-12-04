use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

pub struct FeedbackAnswer<'a> {
    pub outcome: &'a str,
    pub reason: Option<&'a str>,
    pub note: Option<&'a str>,
}

pub fn build_feedback_record(
    report: &Value,
    finding_index: f64,
    answer: FeedbackAnswer<'_>,
    now: &str,
) -> Result<Value, String> {
    let findings = report["findings"]
        .as_array()
        .ok_or("missing findings array")?;
    if !finding_index.is_finite()
        || finding_index < 0.0
        || finding_index.fract() != 0.0
        || finding_index >= findings.len() as f64
    {
        return Ok(json!({"status": "finding-not-found"}));
    }

    let index = finding_index as usize;
    let finding = &findings[index];
    let report_identity = json!({
        "schemaVersion": report.get("schemaVersion").and_then(Value::as_u64)
            .ok_or("missing report schema version")?,
        "contentDigest": digest_canonical(report)?,
    });
    let finding_identity = json!({
        "index": index,
        "rule": finding["rule"].as_str().ok_or("missing finding rule")?,
        "digest": digest_canonical(finding)?,
    });
    let source_identity = json!({
        "base": report.get("base").filter(|member| member.is_null() || member.is_string())
            .ok_or("missing source base")?,
        "head": report["head"].as_str().ok_or("missing source head")?,
        "range": report.get("range").filter(|member| member.is_null() || member.is_string())
            .ok_or("missing source range")?,
    });
    let record_id =
        compute_feedback_record_id(&report_identity, &finding_identity, &source_identity)?;
    let mut record = json!({
        "schemaVersion": 1,
        "recordId": record_id,
        "report": report_identity,
        "finding": finding_identity,
        "source": source_identity,
        "outcome": answer.outcome,
        "recordedAt": now,
        "updatedAt": now,
    });
    if let Some(reason) = answer.reason {
        record["reason"] = Value::from(reason);
    }
    if let Some(note) = answer.note {
        record["note"] = Value::from(note);
    }
    Ok(json!({"status": "ok", "record": record}))
}

fn compute_feedback_record_id(
    report: &Value,
    finding: &Value,
    source: &Value,
) -> Result<String, String> {
    let digest =
        digest_canonical(&json!({"report": report, "finding": finding, "source": source}))?;
    let hex = digest
        .strip_prefix("sha256:")
        .ok_or("unexpected digest format")?;
    Ok(format!("fb:{hex}"))
}

pub fn matches_record_id(record: &Value) -> Result<bool, String> {
    let (Some(record_id), Some(report), Some(finding), Some(source)) = (
        record["recordId"].as_str(),
        record.get("report").filter(|value| value.is_object()),
        record.get("finding").filter(|value| value.is_object()),
        record.get("source").filter(|value| value.is_object()),
    ) else {
        return Ok(false);
    };
    Ok(record_id == compute_feedback_record_id(report, finding, source)?)
}
