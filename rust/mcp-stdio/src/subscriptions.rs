use std::collections::HashSet;

use serde_json::{Value, json};

const MAX_SUBSCRIPTIONS: usize = 1024;
const CHANGE_FILTERS: &[&str] = &[
    "toolsListChanged",
    "promptsListChanged",
    "resourcesListChanged",
];

#[derive(Default)]
pub(super) struct Subscriptions {
    active: HashSet<String>,
}

impl Subscriptions {
    pub(super) fn listen(&mut self, id: &Value, request: &Value) -> Value {
        if self.active.len() >= MAX_SUBSCRIPTIONS {
            return super::error_value(id, -32603, "Subscription limit reached", None);
        }
        let Some(filter) = request.as_object().filter(|filter| {
            CHANGE_FILTERS
                .iter()
                .all(|key| filter.get(*key).is_none_or(Value::is_boolean))
                && filter.get("resourceSubscriptions").is_none_or(|uris| {
                    uris.as_array()
                        .is_some_and(|uris| uris.iter().all(Value::is_string))
                })
        }) else {
            return super::error_value(
                id,
                -32602,
                "Invalid params: 'notifications' is required and must be a valid SubscriptionFilter",
                None,
            );
        };
        let honored = ["toolsListChanged", "resourcesListChanged"]
            .into_iter()
            .filter(|key| filter.get(*key) == Some(&Value::Bool(true)))
            .map(|key| (key.to_owned(), Value::Bool(true)))
            .collect::<serde_json::Map<_, _>>();
        self.active.insert(id.to_string());
        json!({
            "jsonrpc":"2.0","method":"notifications/subscriptions/acknowledged",
            "params":{"notifications":honored,"_meta":{"io.modelcontextprotocol/subscriptionId":id}}
        })
    }

    pub(super) fn cancel(&mut self, id: &Value) -> bool {
        self.active.remove(&id.to_string())
    }
}
