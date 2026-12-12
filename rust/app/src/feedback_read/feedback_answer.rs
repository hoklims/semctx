use semctx_cli_args::ParsedArgs;
use serde_json::{Value, json};

use super::Outcome;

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
    #[cfg(unix)]
    pub(super) fn is_valid(&self) -> bool {
        OUTCOMES.contains(&self.outcome)
            && self.reason.is_none_or(|reason| REASONS.contains(&reason))
            && self
                .note
                .is_none_or(|note| note.encode_utf16().count() <= NOTE_LIMIT)
    }
}

pub(super) fn update_answer<'a>(args: &ParsedArgs<'a>) -> Result<Answer<'a>, Outcome> {
    let outcome = args.flag_string("outcome").ok_or_else(|| {
        Outcome::failure(
            format!("[INVALID_TASK_INPUT] usage: semctx feedback update <record-id> --outcome <{}> [--reason <code>] [--note <text>]", OUTCOMES.join("|")),
            None,
        )
    })?;
    if !OUTCOMES.contains(&outcome) {
        return Err(Outcome::failure(
            format!(
                "[INVALID_TASK_INPUT] --outcome must be one of {}, got \"{outcome}\"",
                OUTCOMES.join("|")
            ),
            Some(json!({"outcome": outcome})),
        ));
    }
    let reason = args.flag_string("reason");
    if let Some(reason) = reason.filter(|reason| !REASONS.contains(reason)) {
        return Err(Outcome::failure(
            format!(
                "[INVALID_TASK_INPUT] --reason must be one of {}, got \"{reason}\"",
                REASONS.join("|")
            ),
            Some(json!({"reason": reason})),
        ));
    }
    let note = args.flag_string("note");
    if let Some(length) = note
        .map(|note| note.encode_utf16().count())
        .filter(|length| *length > NOTE_LIMIT)
    {
        return Err(Outcome::failure(
            format!("[INVALID_TASK_INPUT] --note must be at most {NOTE_LIMIT} characters"),
            Some(json!({"length": length})),
        ));
    }
    Ok(Answer {
        outcome,
        reason,
        note,
    })
}

pub(super) fn update_projection(
    record: &Value,
    answer: Answer<'_>,
    timestamp: &str,
) -> Option<Value> {
    let mut updated = record.as_object()?.clone();
    updated.shift_remove("reason");
    updated.shift_remove("note");
    updated.insert("outcome".into(), json!(answer.outcome));
    if let Some(reason) = answer.reason {
        updated.insert("reason".into(), json!(reason));
    }
    if let Some(note) = answer.note {
        updated.insert("note".into(), json!(note));
    }
    updated.insert("updatedAt".into(), json!(timestamp));
    Some(Value::Object(updated))
}
