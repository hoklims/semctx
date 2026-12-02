use crate::PackError;
use context_priority::RankingPolicy;
use serde::Deserialize;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskFrame {
    pub id: String,
    raw_task: String,
    pub mode: String,
    pub capabilities: Vec<String>,
    pub bounded_contexts: Vec<String>,
    pub hard_invariants: Vec<String>,
    pub risk_surfaces: Vec<String>,
    pub hypotheses: Vec<Hypothesis>,
    created_at: String,
}

#[derive(Deserialize)]
pub(crate) struct Hypothesis {
    pub statement: String,
    pub status: String,
}

impl TaskFrame {
    pub(crate) fn read(value: &Value, now: &str) -> Result<Self, PackError> {
        let task: Self =
            serde_json::from_value(value.clone()).map_err(|_| PackError::UnsupportedTask)?;
        if task.id.is_empty()
            || task.raw_task.is_empty()
            || !matches!(
                task.mode.as_str(),
                "bugfix"
                    | "feature"
                    | "refactor"
                    | "audit"
                    | "performance"
                    | "security"
                    | "migration"
            )
            || task.hypotheses.iter().any(|hypothesis| {
                !matches!(
                    hypothesis.status.as_str(),
                    "unverified" | "supported" | "rejected"
                )
            })
            || !iso_millis(now)
            || !iso_millis(&task.created_at)
        {
            return Err(PackError::UnsupportedTask);
        }
        Ok(task)
    }

    pub(crate) fn policy(&self) -> Result<(&'static str, RankingPolicy), PackError> {
        let text = format!(
            "{} {} {}",
            self.raw_task,
            self.capabilities.join(" "),
            self.risk_surfaces.join(" ")
        )
        .to_lowercase();
        let mentions = |needles: &[&str]| needles.iter().any(|needle| text.contains(needle));
        let ordinary = ["deprecated", "contradicted"];
        let security = ["deprecated", "contradicted", "unverified", "inferred"];
        let reported = ["contradicted"];
        let verified = ["statically_verified", "tested", "runtime_verified"];
        let runtime = ["tested", "runtime_verified", "statically_verified"];
        let (question, preferred, disallowed, required): (&str, &[&str], &[&str], Option<&[&str]>) =
            if self.mode == "security" {
                (
                    "security",
                    &["invariant", "contract", "behavior", "risk"],
                    &security,
                    Some(&verified),
                )
            } else if self.mode == "performance" {
                (
                    "runtime_behavior",
                    &["behavior", "invariant", "capability"],
                    &ordinary,
                    Some(&runtime),
                )
            } else if self.mode == "migration"
                || mentions(&[
                    "persist",
                    "database",
                    "migration",
                    "schema",
                    "sql",
                    "table",
                    "storage",
                    "column",
                ])
            {
                (
                    "persistence",
                    &["invariant", "contract", "decision"],
                    &ordinary,
                    None,
                )
            } else if mentions(&[
                "public api",
                "exported",
                "interface",
                "signature",
                "endpoint",
                "contract",
            ]) {
                (
                    "public_api",
                    &["contract", "capability", "behavior"],
                    &ordinary,
                    Some(&verified),
                )
            } else if mentions(&[
                "why",
                "history",
                "historical",
                "decision",
                "rationale",
                "reason",
                "adr",
            ]) {
                (
                    "historical_reason",
                    &["decision", "capability"],
                    &reported,
                    None,
                )
            } else if mentions(&["style", "convention", "formatting", "naming", "lint"]) {
                (
                    "style",
                    &["capability", "behavior", "contract"],
                    &ordinary,
                    None,
                )
            } else {
                (
                    "business_rule",
                    &["invariant", "capability", "behavior", "decision"],
                    &ordinary,
                    None,
                )
            };
        let policy = serde_json::from_value(json!({
            "questionKind": question,
            "preferredClaimKinds": preferred,
            "disallowedStatuses": disallowed,
            "requiredVerificationStatuses": required,
        }))
        .map_err(|_| PackError::UnsupportedTask)?;
        Ok((question, policy))
    }
}

pub(crate) fn slug_id(prefix: &str, name: &str) -> String {
    let lowercase = name.to_lowercase();
    let folded: String = lowercase.nfkd().filter(char::is_ascii).collect();
    let mut slug = folded
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    slug.truncate(60);
    format!("{prefix}:{}", if slug.is_empty() { "empty" } else { &slug })
}

fn iso_millis(value: &str) -> bool {
    let separators = [
        (4, b'-'),
        (7, b'-'),
        (10, b'T'),
        (13, b':'),
        (16, b':'),
        (19, b'.'),
        (23, b'Z'),
    ];
    value.len() == 24
        && value.bytes().enumerate().all(|(index, byte)| {
            separators
                .iter()
                .find(|(position, _)| *position == index)
                .map_or_else(|| byte.is_ascii_digit(), |(_, expected)| byte == *expected)
        })
}
