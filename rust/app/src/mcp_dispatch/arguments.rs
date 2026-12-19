use serde_json::Value;

use super::response::PREFLIGHT_DEFAULT_MS;

pub(crate) fn preflight_budget(budget: Option<&Value>) -> Option<u64> {
    let Some(budget) = budget else {
        return Some(PREFLIGHT_DEFAULT_MS);
    };
    budget
        .as_f64()
        .filter(|value| value.fract() == 0.0 && (1_000.0..=600_000.0).contains(value))
        .map(|value| value as u64)
}

pub(crate) fn valid_slice_arguments(arguments: &Value) -> bool {
    ["changeId", "symbolRef", "claimRef"]
        .iter()
        .all(|key| arguments.get(key).is_none_or(Value::is_string))
        && arguments
            .get("maxNodes")
            .is_none_or(|value| crate::semantic_slice::mcp_max_nodes(value).is_some())
}

pub(crate) fn valid_health_arguments(arguments: &Value) -> bool {
    arguments.get("section").is_none_or(|value| {
        matches!(
            value.as_str(),
            Some(
                "candidates"
                    | "capabilities"
                    | "evaluations"
                    | "workspace_nodes"
                    | "workspace_edges"
                    | "workspace_candidates"
                    | "workspace_diagnostics"
            )
        )
    }) && arguments.get("cursor").is_none_or(|value| {
        value
            .as_str()
            .is_some_and(|cursor| !cursor.is_empty() && cursor.encode_utf16().count() <= 1_024)
    }) && arguments.get("limit").is_none_or(|value| {
        value
            .as_f64()
            .is_some_and(|limit| limit.fract() == 0.0 && (1.0..=100.0).contains(&limit))
    })
}

pub(crate) fn valid_inspect_arguments(arguments: &Value) -> bool {
    arguments["query"]
        .as_str()
        .is_some_and(|query| !query.is_empty())
        && arguments.get("kind").is_none_or(|kind| {
            matches!(
                kind.as_str(),
                Some(
                    "symbol"
                        | "capability"
                        | "invariant"
                        | "contract"
                        | "test"
                        | "document"
                        | "any"
                )
            )
        })
}

pub(crate) fn valid_prepare_task_arguments(arguments: &Value) -> bool {
    arguments["task"]
        .as_str()
        .is_some_and(|task| !task.is_empty())
        && arguments
            .get("mode")
            .is_none_or(|mode| mode.as_str().is_some_and(crate::task_create::valid_mode))
}

pub(crate) fn input_within_public_budget(input: &Value) -> bool {
    let mut pending = vec![(input, 0)];
    let mut nodes = 0;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if nodes > 100_000 || depth > 64 {
            return false;
        }
        if let Some(array) = value.as_array() {
            if array.len() > 50_000 {
                return false;
            }
            pending.extend(array.iter().map(|value| (value, depth + 1)));
        }
        if let Some(object) = value.as_object() {
            if object.keys().any(|key| key.encode_utf16().count() > 1_024) {
                return false;
            }
            pending.extend(object.values().map(|value| (value, depth + 1)));
        }
        if pending.len() + nodes > 100_000 {
            return false;
        }
    }
    true
}
