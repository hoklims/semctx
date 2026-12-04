use semctx_canonical::digest_canonical;
use serde_json::{Value, json, value::RawValue};
use time::{OffsetDateTime, UtcOffset};

const MAX_REPORT_BYTES: usize = 1024 * 1024;
const MAX_FINDINGS: usize = 1024;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub(super) fn timestamp(now: OffsetDateTime) -> Option<String> {
    let utc = now.to_offset(UtcOffset::UTC);
    if utc.year() < 0 {
        return None;
    }
    utc.format(TIMESTAMP).ok()
}

const TIMESTAMP: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);
const EMPTY_ARRAYS: &[&str] = &[
    "changedSymbols",
    "impactedContracts",
    "impactedInvariants",
    "recommendedTests",
    "contradictions",
];
const REQUIRED: &[&str] = &[
    "schemaVersion",
    "verdict",
    "base",
    "head",
    "mergeBase",
    "range",
    "changedFiles",
    "changedSymbols",
    "impactedContracts",
    "impactedInvariants",
    "recommendedTests",
    "contradictions",
    "unknowns",
    "findings",
    "summary",
];

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    InvalidAnswer,
    InvalidFindingIndex,
    MalformedJson,
    UnsupportedReport,
    FindingNotFound { index: u64, count: usize },
    UnsupportedRecord,
}

pub struct Answer<'a> {
    pub outcome: &'a str,
    pub reason: Option<&'a str>,
    pub note: Option<&'a str>,
}

pub(super) const OUTCOMES: &[&str] = &["useful", "ignored", "unclear", "suspected-error"];
pub(super) const REASONS: &[&str] = &[
    "false-positive",
    "already-known",
    "not-relevant",
    "too-noisy",
    "confirmed-correct",
    "other",
];
pub(super) const NOTE_LIMIT: usize = 500;

impl Answer<'_> {
    fn is_valid(&self) -> bool {
        OUTCOMES.contains(&self.outcome)
            && self.reason.is_none_or(|reason| REASONS.contains(&reason))
            && self
                .note
                .is_none_or(|note| note.encode_utf16().count() <= NOTE_LIMIT)
    }
}

pub fn first_record(
    raw: &str,
    index: u64,
    answer: Answer<'_>,
    now: OffsetDateTime,
) -> Result<Value, Refusal> {
    if index > MAX_SAFE_INTEGER {
        return Err(Refusal::InvalidFindingIndex);
    }
    if !answer.is_valid() {
        return Err(Refusal::InvalidAnswer);
    }
    if raw.len() > MAX_REPORT_BYTES {
        return Err(Refusal::UnsupportedReport);
    }
    let report: Value = match serde_json::from_str(raw) {
        Ok(report) => report,
        Err(_) if serde_json::from_str::<&RawValue>(raw).is_ok() => {
            return Err(Refusal::UnsupportedReport);
        }
        Err(_) => return Err(Refusal::MalformedJson),
    };
    if !validate_report(&report) {
        return Err(Refusal::UnsupportedReport);
    }
    let findings = report["findings"]
        .as_array()
        .ok_or(Refusal::UnsupportedReport)?;
    let finding = usize::try_from(index)
        .ok()
        .and_then(|index| findings.get(index))
        .ok_or(Refusal::FindingNotFound {
            index,
            count: findings.len(),
        })?;
    if finding["rule"].as_str().is_none_or(str::is_empty) {
        return Err(Refusal::UnsupportedRecord);
    }
    let digest = |value| digest_canonical(value).map_err(|_| Refusal::UnsupportedRecord);
    let source = json!({"base":report["base"],"head":report["head"],"range":report["range"]});
    let finding = json!({"index":index,"rule":finding["rule"],"digest":digest(finding)?});
    let report = json!({"schemaVersion":1,"contentDigest":digest(&report)?});
    let identity = digest(&json!({"report":report,"finding":finding,"source":source}))?;
    let timestamp = timestamp(now).ok_or(Refusal::UnsupportedRecord)?;
    let mut record = json!({
        "schemaVersion":1,"recordId":format!("fb:{}", identity.strip_prefix("sha256:").ok_or(Refusal::UnsupportedRecord)?),
        "report":report,"finding":finding,"source":source,"outcome":answer.outcome,
    });
    if let Some(reason) = answer.reason {
        record["reason"] = json!(reason);
    }
    if let Some(note) = answer.note {
        record["note"] = json!(note);
    }
    record["recordedAt"] = json!(timestamp);
    record["updatedAt"] = json!(timestamp);
    Ok(record)
}

fn validate_report(report: &Value) -> bool {
    exact(report, REQUIRED)
        && report["schemaVersion"].as_f64() == Some(1.0)
        && matches!(report["verdict"].as_str(), Some("PASS" | "WARN" | "BLOCK"))
        && report["head"].is_string()
        && ["base", "mergeBase", "range"]
            .iter()
            .all(|key| report[*key].is_null() || report[*key].is_string())
        && ["changedFiles", "unknowns"]
            .iter()
            .all(|key| strings(&report[*key]))
        && EMPTY_ARRAYS
            .iter()
            .all(|key| report[*key].as_array().is_some_and(Vec::is_empty))
        && exact(&report["summary"], &["blockCount", "warnCount"])
        && ["blockCount", "warnCount"].iter().all(|key| {
            report["summary"][*key]
                .as_u64()
                .is_some_and(|value| value <= MAX_SAFE_INTEGER)
        })
        && report["findings"].as_array().is_some_and(|findings| {
            findings.len() <= MAX_FINDINGS && findings.iter().all(valid_finding)
        })
}

fn valid_finding(finding: &Value) -> bool {
    exact(
        finding,
        &[
            "rule",
            "tier",
            "severity",
            "message",
            "nodeIds",
            "locations",
        ],
    ) && finding["rule"].is_string()
        && finding["message"].is_string()
        && matches!(finding["tier"].as_str(), Some("strict" | "advisory"))
        && matches!(finding["severity"].as_str(), Some("warn" | "block"))
        && strings(&finding["nodeIds"])
        && finding["locations"].as_array().is_some_and(|locations| {
            locations.iter().all(|location| {
                location["file"].is_string()
                    && (exact(location, &["file"])
                        || (exact(location, &["file", "line"])
                            && location["line"]
                                .as_u64()
                                .is_some_and(|line| line <= MAX_SAFE_INTEGER)))
            })
        })
}

fn exact(value: &Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == fields.len() && fields.iter().all(|field| object.contains_key(*field))
    })
}

fn strings(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|values| values.iter().all(Value::is_string))
}
