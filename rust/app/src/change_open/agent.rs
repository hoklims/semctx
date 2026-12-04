use serde_json::{Value, json};

use super::cli::{ordinary_statement, slug};

pub(crate) fn valid_agent_shape(arguments: &Value) -> bool {
    let Some(input) = arguments.as_object() else {
        return false;
    };
    ["repositoryRoot", "id", "statement"]
        .into_iter()
        .all(|name| {
            input
                .get(name)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.is_empty())
        })
        && input.get("draft").is_none_or(Value::is_boolean)
        && [
            "serves",
            "preserves",
            "requires",
            "unknowns",
            "links",
            "tags",
        ]
        .into_iter()
        .all(|name| {
            input.get(name).is_none_or(|value| {
                value
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            })
        })
}

pub(super) struct PreparedAgentChange {
    pub(super) filename: String,
    pub(super) text: String,
    pub(super) contract: Value,
}

pub(super) fn prepare(arguments: &Value) -> Option<PreparedAgentChange> {
    let input = arguments.as_object()?;
    for (name, value) in input {
        match name.as_str() {
            "repositoryRoot" | "id" | "statement" if value.is_string() => {}
            "draft" if value.is_boolean() => {}
            "serves" | "preserves" | "requires" | "unknowns" | "links" | "tags"
                if value.as_array().is_some_and(Vec::is_empty) => {}
            _ => return None,
        }
    }
    let raw = input.get("id").and_then(Value::as_str)?;
    let id = format!("change.{}", slug(raw)?);
    let statement = input
        .get("statement")
        .and_then(Value::as_str)
        .filter(|value| {
            value.len() <= 512
                && ordinary_statement(value)
                && !value.contains(['\u{2028}', '\u{2029}', '\u{feff}'])
        })?;
    let lifecycle = if arguments["draft"] == true {
        "draft"
    } else {
        "active"
    };
    let filename = format!("{id}.sem");
    let relative = format!(".semctx/semantic/changes/{filename}");
    let contract = json!({
        "id": id, "statement": statement, "lifecycle": lifecycle, "provenance": "agent",
        "sourceRefs": [{"file": relative, "line": 1}],
        "serves": [], "preserves": [], "requiresEvidence": [], "openUnknowns": [],
        "repositoryLinks": [], "tags": [],
    });
    let text = format!(
        "change {id}\n  statement: {statement}\n  status: {lifecycle}\n  provenance: agent\n"
    );
    Some(PreparedAgentChange {
        filename,
        text,
        contract,
    })
}
