use serde_json::Value;

pub(super) const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub(super) const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub(super) const CLIENT: &str = "io.modelcontextprotocol/clientInfo";
pub(super) const LEVEL: &str = "io.modelcontextprotocol/logLevel";
pub(super) const LEVELS: &[&str] = &[
    "debug",
    "info",
    "notice",
    "warning",
    "error",
    "critical",
    "alert",
    "emergency",
];

pub(super) struct Envelope<'a> {
    meta: Option<&'a Value>,
}

impl<'a> Envelope<'a> {
    pub(super) fn new(meta: Option<&'a Value>) -> Self {
        Self { meta }
    }

    pub(super) fn claims_modern(&self) -> bool {
        self.meta.and_then(|meta| meta.get(VERSION)).is_some()
    }

    pub(super) fn version(&self) -> Option<&'a str> {
        self.meta?.get(VERSION)?.as_str()
    }

    pub(super) fn is_lifted(&self) -> bool {
        self.meta.is_some_and(|meta| {
            [VERSION, CLIENT, CAPABILITIES, LEVEL]
                .iter()
                .any(|key| meta.get(*key).is_some())
        })
    }

    pub(super) fn initial_issue(&self) -> Option<(String, String)> {
        let meta = self.meta?;
        for key in [VERSION, CAPABILITIES] {
            if meta.get(key).is_none() {
                return Some((key.into(), "missing".into()));
            }
        }
        self.issues().into_iter().next()
    }

    pub(super) fn issues(&self) -> Vec<(String, String)> {
        let mut issues = Vec::new();
        let Some(meta) = self.meta else {
            return issues;
        };
        expected(&mut issues, VERSION, meta.get(VERSION), "string");
        if let Some(client) = meta.get(CLIENT) {
            client_info(&mut issues, client);
        }
        if let Some(capabilities) = meta.get(CAPABILITIES).filter(|value| value.is_object()) {
            client_capabilities(&mut issues, capabilities);
        } else {
            expected(&mut issues, CAPABILITIES, meta.get(CAPABILITIES), "object");
        }
        if meta
            .get(LEVEL)
            .is_some_and(|level| level.as_str().is_none_or(|level| !LEVELS.contains(&level)))
        {
            let choices = LEVELS
                .iter()
                .map(|name| format!("{name:?}"))
                .collect::<Vec<_>>()
                .join("|");
            issues.push((
                LEVEL.into(),
                format!("Invalid option: expected one of {choices}"),
            ));
        }
        issues
    }
}

fn expected(
    issues: &mut Vec<(String, String)>,
    path: &str,
    value: Option<&Value>,
    kind: &str,
) -> bool {
    if super::value_type(value) == kind || (kind == "record" && value.is_some_and(Value::is_object))
    {
        return true;
    }
    issues.push((path.to_owned(), super::type_message(kind, value)));
    false
}

fn optional_fields(
    issues: &mut Vec<(String, String)>,
    path: &str,
    object: &Value,
    fields: &[(&str, &str)],
) {
    for (field, kind) in fields {
        if let Some(value) = object.get(*field) {
            expected(issues, &format!("{path}.{field}"), Some(value), kind);
        }
    }
}

fn client_info(issues: &mut Vec<(String, String)>, client: &Value) {
    if !expected(issues, CLIENT, Some(client), "object") {
        return;
    }
    expected(
        issues,
        &format!("{CLIENT}.name"),
        client.get("name"),
        "string",
    );
    optional_fields(issues, CLIENT, client, &[("title", "string")]);
    if let Some(icons) = client.get("icons")
        && expected(issues, &format!("{CLIENT}.icons"), Some(icons), "array")
        && let Some(icons) = icons.as_array()
    {
        for (index, icon) in icons.iter().enumerate() {
            let path = format!("{CLIENT}.icons.{index}");
            if !expected(issues, &path, Some(icon), "object") {
                continue;
            }
            expected(issues, &format!("{path}.src"), icon.get("src"), "string");
            optional_fields(
                issues,
                &path,
                icon,
                &[("mimeType", "string"), ("sizes", "array")],
            );
            if let Some(sizes) = icon.get("sizes").and_then(Value::as_array) {
                for (index, size) in sizes.iter().enumerate() {
                    expected(
                        issues,
                        &format!("{path}.sizes.{index}"),
                        Some(size),
                        "string",
                    );
                }
            }
            if icon
                .get("theme")
                .is_some_and(|value| !matches!(value.as_str(), Some("light" | "dark")))
            {
                issues.push((
                    format!("{path}.theme"),
                    "Invalid option: expected one of \"light\"|\"dark\"".into(),
                ));
            }
        }
    }
    expected(
        issues,
        &format!("{CLIENT}.version"),
        client.get("version"),
        "string",
    );
    optional_fields(
        issues,
        CLIENT,
        client,
        &[("websiteUrl", "string"), ("description", "string")],
    );
}

fn client_capabilities(issues: &mut Vec<(String, String)>, capabilities: &Value) {
    for name in [
        "experimental",
        "sampling",
        "elicitation",
        "roots",
        "extensions",
    ] {
        let Some(value) = capabilities.get(name) else {
            continue;
        };
        let path = format!("{CAPABILITIES}.{name}");
        let record = matches!(name, "experimental" | "extensions");
        if !expected(
            issues,
            &path,
            Some(value),
            if record { "record" } else { "object" },
        ) {
            continue;
        }
        match name {
            "experimental" | "extensions" => {
                if let Some(entries) = value.as_object() {
                    for (key, entry) in entries {
                        expected(issues, &format!("{path}.{key}"), Some(entry), "record");
                    }
                }
            }
            "sampling" => optional_fields(
                issues,
                &path,
                value,
                &[("context", "record"), ("tools", "record")],
            ),
            "elicitation" => {
                if let Some(form) = value.get("form")
                    && expected(issues, &format!("{path}.form"), Some(form), "object")
                {
                    optional_fields(
                        issues,
                        &format!("{path}.form"),
                        form,
                        &[("applyDefaults", "boolean")],
                    );
                }
                optional_fields(issues, &path, value, &[("url", "record")]);
            }
            "roots" => optional_fields(issues, &path, value, &[("listChanged", "boolean")]),
            _ => {}
        }
    }
}
