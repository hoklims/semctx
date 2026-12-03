use semctx_config_projection::blocking_condition;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use time::OffsetDateTime;

pub(super) fn aggregate(records: &[Value], now: OffsetDateTime) -> Option<Value> {
    let timestamp = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    );
    let generated_at = now.format(timestamp).ok()?;
    let mut known = 0;
    let mut outcomes = BTreeMap::<_, usize>::new();
    let mut rule_outcomes = BTreeMap::<_, usize>::new();
    let mut reasons = BTreeMap::<_, usize>::new();
    for record in records {
        let condition = blocking_condition(record["finding"]["rule"].as_str()?);
        known += usize::from(condition.is_some());
        let outcome = record["outcome"].as_str()?;
        *outcomes.entry(outcome).or_default() += 1;
        *rule_outcomes
            .entry((condition.unwrap_or("other"), outcome))
            .or_default() += 1;
        if let Some(reason) = record.get("reason") {
            *reasons.entry(reason.as_str()?).or_default() += 1;
        }
    }
    let by_outcome: Vec<_> = outcomes
        .into_iter()
        .map(|(outcome, count)| json!({"outcome": outcome, "count": count}))
        .collect();
    let by_rule_outcome: Vec<_> = rule_outcomes
        .into_iter()
        .map(|((rule, outcome), count)| json!({"rule": rule, "outcome": outcome, "count": count}))
        .collect();
    let by_reason: Vec<_> = reasons
        .into_iter()
        .map(|(reason, count)| json!({"reason": reason, "count": count}))
        .collect();
    Some(json!({
        "schemaVersion": 1,
        "kind": "feedback_aggregate",
        "generatedAt": generated_at,
        "totals": { "total": records.len(), "known": known, "absent": records.len() - known },
        "byOutcome": by_outcome,
        "byRuleOutcome": by_rule_outcome,
        "byReason": by_reason,
    }))
}
