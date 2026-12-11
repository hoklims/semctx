mod cancellable;
mod envelope;
mod raw_refusal;
mod resources;
mod subscriptions;

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

pub const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_MESSAGE_DIAGNOSTIC: &str =
    "semctx MCP message exceeds 32 MiB; omit gitDiff to read the diff from Git.";
const MODERN_VERSION: &str = "2026-07-28";
const LATEST_LEGACY_VERSION: &str = "2025-11-25";
const LEGACY_VERSIONS: &[&str] = &[
    LATEST_LEGACY_VERSION,
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];
const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
const ENVELOPE_PREFIX: &str = "Invalid _meta envelope for protocol revision 2026-07-28";
const ENVELOPE_MISSING: &str = "Request is missing the required _meta envelope for protocol revision 2026-07-28 (io.modelcontextprotocol/protocolVersion, io.modelcontextprotocol/clientCapabilities)";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Era {
    Opening,
    Probe,
    Legacy,
    Modern,
}

pub use cancellable::{Cancellation, serve_cancellable, serve_cancellable_recovering};

pub struct RecoveredToolCall<R> {
    pub envelope: Value,
    pub arguments: R,
}

enum Reply<'a> {
    Value(Value),
    RawMetadata(raw_refusal::MetadataReply<'a>),
    UnknownTool {
        id: Value,
        name: &'a serde_json::value::RawValue,
    },
}

enum Admission<R> {
    Decoded,
    Recovered(R),
}

enum Submission {
    Complete(Option<Value>),
    Deferred,
    Busy,
}

trait ToolCalls<R> {
    fn submit(
        &mut self,
        id: &Value,
        modern: bool,
        name: &str,
        arguments: Value,
        recovered: Option<R>,
    ) -> Submission;
    fn cancel(&mut self, _id: &Value) {}
}

struct SynchronousCall<F>(F);

impl<F: FnMut(&str, Value) -> Option<Value>> ToolCalls<()> for SynchronousCall<F> {
    fn submit(
        &mut self,
        _: &Value,
        _: bool,
        name: &str,
        arguments: Value,
        _: Option<()>,
    ) -> Submission {
        Submission::Complete(self.0(name, arguments))
    }
}

pub fn serve(
    input: impl BufRead,
    mut output: impl Write,
    diagnostics: impl Write,
    version: &str,
    catalogue: &[Value],
    call: impl FnMut(&str, Value) -> Option<Value>,
) -> io::Result<()> {
    let identity = json!({"name":"semctx","version":version});
    serve_messages(
        input,
        diagnostics,
        &identity,
        catalogue,
        &mut SynchronousCall(call),
        |_| None,
        |reply| write_reply(&mut output, reply),
    )
}

fn serve_messages<R>(
    mut input: impl BufRead,
    mut diagnostics: impl Write,
    identity: &Value,
    catalogue: &[Value],
    calls: &mut impl ToolCalls<R>,
    recover: impl Fn(&[u8]) -> Option<RecoveredToolCall<R>>,
    mut send: impl FnMut(&Reply<'_>) -> io::Result<()>,
) -> io::Result<()> {
    let mut era = Era::Opening;
    let mut subscriptions = subscriptions::Subscriptions::default();
    let mut frame = Vec::new();
    loop {
        let bytes = input.fill_buf()?;
        if bytes.is_empty() {
            return Ok(());
        }
        let line = bytes.iter().position(|byte| *byte == b'\n');
        let used = line.map_or(bytes.len(), |position| position + 1);
        if frame.len() + used > MAX_MESSAGE_BYTES {
            writeln!(diagnostics, "{MAX_MESSAGE_DIAGNOSTIC}")?;
            return Ok(());
        }
        frame.extend_from_slice(&bytes[..used]);
        input.consume(used);
        if line.is_none() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&String::from_utf8_lossy(&frame)) {
            Ok(message) => dispatch(
                &mut era,
                &mut subscriptions,
                &message,
                identity,
                catalogue,
                calls,
                Admission::Decoded,
            ),
            Err(_) => {
                if let Some(reply) = raw_refusal::recover(&frame, catalogue, &mut era) {
                    reply
                } else {
                    recover(&frame).and_then(|call| {
                        dispatch(
                            &mut era,
                            &mut subscriptions,
                            &call.envelope,
                            identity,
                            catalogue,
                            calls,
                            Admission::Recovered(call.arguments),
                        )
                    })
                }
            }
        };
        if let Some(reply) = reply {
            send(&reply)?;
        }
        frame.clear();
        if frame.capacity() > 64 * 1024 {
            frame.shrink_to(64 * 1024);
        }
    }
}

fn write_reply(mut output: impl Write, reply: &Reply<'_>) -> io::Result<()> {
    match reply {
        Reply::Value(value) => serde_json::to_writer(&mut output, value)?,
        Reply::RawMetadata(reply) => {
            let mut buffer = io::BufWriter::with_capacity(8 * 1024, &mut output);
            raw_refusal::write_metadata_error(&mut buffer, reply)?;
            buffer.flush()?;
        }
        Reply::UnknownTool { id, name } => {
            let mut buffer = io::BufWriter::with_capacity(8 * 1024, &mut output);
            raw_refusal::write_unknown_tool(&mut buffer, id, name)?;
            buffer.flush()?;
        }
    }
    output.write_all(b"\n")?;
    output.flush()
}

fn dispatch<'a, R>(
    era: &mut Era,
    subscriptions: &mut subscriptions::Subscriptions,
    message: &Value,
    identity: &Value,
    catalogue: &[Value],
    calls: &mut impl ToolCalls<R>,
    admission: Admission<R>,
) -> Option<Reply<'a>> {
    let recovered = match admission {
        Admission::Decoded => None,
        Admission::Recovered(arguments) => Some(arguments),
    };
    let method = Some(message["method"].as_str()?);
    let id = message.get("id").map(normalize_request_id);
    if message["jsonrpc"] != "2.0"
        || matches!(id, Some(None))
        || message
            .as_object()?
            .keys()
            .any(|key| !matches!(key.as_str(), "jsonrpc" | "method" | "id" | "params"))
        || message
            .get("params")
            .is_some_and(|params| !params.is_object())
    {
        return None;
    }
    let id = id.flatten();
    let id = id.as_ref();
    let params = &message["params"];
    let meta = params.get("_meta");
    if meta.is_some_and(|meta| {
        !meta.is_object()
            || meta
                .get("progressToken")
                .is_some_and(|token| normalize_request_id(token).is_none())
    }) {
        return None;
    }
    let envelope = envelope::Envelope::new(meta);
    let claims_modern = envelope.claims_modern();
    let issue = envelope.initial_issue();
    if matches!(era, Era::Opening | Era::Probe) {
        if claims_modern && (method != Some("initialize") || issue.is_none()) {
            if let Some((key, problem)) = issue.as_ref() {
                return id.map(|id| {
                    error(
                        id,
                        -32602,
                        format!("{ENVELOPE_PREFIX}: {key}: {problem}"),
                        Some(json!({"envelope":{"key":key,"problem":problem}})),
                    )
                });
            }
            if envelope.version() != Some(MODERN_VERSION) {
                return id.map(|id| unsupported_version(id, envelope.version()));
            }
            *era = if method == Some("server/discover") || (*era == Era::Probe && id.is_none()) {
                Era::Probe
            } else {
                Era::Modern
            };
        } else {
            *era = Era::Legacy;
        }
    }
    let modern = *era != Era::Legacy;
    if method == Some("notifications/cancelled") && id.is_none() {
        if let Some(request_id) = normalize_request_id(&params["requestId"])
            && !(modern && subscriptions.cancel(&request_id))
            && params.get("reason").is_none_or(Value::is_string)
        {
            calls.cancel(&request_id);
        }
        return None;
    }
    let id = id?;
    let Some(method) = method else {
        return Some(error(id, -32601, "Method not found", None));
    };
    if modern && method == "subscriptions/listen" {
        if !claims_modern {
            return Some(error(
                id,
                -32602,
                "Invalid _meta envelope: _meta: the per-request envelope is required on protocol revision 2026-07-28",
                None,
            ));
        }
        if let Some((key, problem)) = issue {
            return Some(error(
                id,
                -32602,
                format!("Invalid _meta envelope: {key}: {problem}"),
                None,
            ));
        }
        if envelope.version() != Some(MODERN_VERSION) {
            return Some(unsupported_version(id, envelope.version()));
        }
        return Some(Reply::Value(
            subscriptions.listen(id, &params["notifications"]),
        ));
    }
    if modern && method == "initialize" && (!claims_modern || issue.is_some()) {
        return params["protocolVersion"]
            .as_str()
            .map(|version| unsupported_version(id, Some(version)));
    }
    let recognized = matches!(
        method,
        "tools/list"
            | "tools/call"
            | "resources/list"
            | "resources/templates/list"
            | "resources/read"
    ) || matches!(
        (modern, method),
        (true, "server/discover") | (false, "initialize" | "ping")
    );
    if !recognized {
        return Some(error(id, -32601, "Method not found", None));
    }
    if modern {
        if !envelope.is_lifted() {
            return Some(error(id, -32602, ENVELOPE_MISSING, None));
        }
        let problems: Vec<_> = envelope
            .issues()
            .into_iter()
            .map(|(_, problem)| problem)
            .collect();
        if !problems.is_empty() {
            return Some(error(
                id,
                -32602,
                format!("{ENVELOPE_PREFIX}: {}", problems.join("; ")),
                None,
            ));
        }
    }
    let capabilities = || json!({"tools":{"listChanged":true},"resources":{"listChanged":true}});
    let result = match method {
        "initialize" => {
            if let Some(errors) = initialization_issues(params) {
                return Some(error(id, -32603, errors, None));
            }
            let protocol = params["protocolVersion"]
                .as_str()
                .filter(|version| LEGACY_VERSIONS.contains(version))
                .unwrap_or(LATEST_LEGACY_VERSION);
            json!({"protocolVersion":protocol,"capabilities":capabilities(),"serverInfo":identity})
        }
        "ping" => json!({}),
        "server/discover" => {
            json!({"supportedVersions":[MODERN_VERSION],"capabilities":capabilities()})
        }
        "tools/list" | "resources/list" | "resources/templates/list" => {
            if let Some(cursor) = params.get("cursor")
                && !cursor.is_string()
            {
                return Some(error(
                    id,
                    -32603,
                    format_issues(vec![type_issue(
                        &["params", "cursor"],
                        "string",
                        Some(cursor),
                    )]),
                    None,
                ));
            }
            match method {
                "tools/list" => json!({"tools":catalogue}),
                "resources/list" => resources::catalogue(),
                _ => json!({"resourceTemplates":[]}),
            }
        }
        "resources/read" => {
            let uri = params.get("uri");
            let Some(uri) = uri.and_then(Value::as_str) else {
                return Some(error(
                    id,
                    -32603,
                    format_issues(vec![type_issue(&["params", "uri"], "string", uri)]),
                    None,
                ));
            };
            match resources::read(uri) {
                Ok(result) => result,
                Err(resources::ReadError::InvalidUri) => {
                    return Some(error(
                        id,
                        -32602,
                        format!("Resource URI {uri} is invalid"),
                        Some(json!({"uri":uri,"reason":"invalid_uri"})),
                    ));
                }
                Err(resources::ReadError::Missing) => {
                    return Some(error(
                        id,
                        -32602,
                        format!("Resource not found: {uri}"),
                        Some(json!({"uri":uri})),
                    ));
                }
            }
        }
        "tools/call" => {
            let name = params.get("name");
            let args = params.get("arguments");
            let mut issues = Vec::new();
            if !name.is_some_and(Value::is_string) {
                issues.push(type_issue(&["params", "name"], "string", name));
            }
            if let Some(args) = args
                && !args.is_object()
            {
                issues.push(type_issue(&["params", "arguments"], "record", Some(args)));
            }
            if !issues.is_empty() {
                return Some(error(
                    id,
                    -32602,
                    format!("Invalid tools/call request: {}", format_issues(issues)),
                    None,
                ));
            }
            let name = name.and_then(Value::as_str)?;
            let submission = if catalogue.iter().any(|tool| tool["name"] == name) {
                calls.submit(
                    id,
                    modern,
                    name,
                    args.cloned().unwrap_or_else(|| json!({})),
                    recovered,
                )
            } else {
                Submission::Complete(None)
            };
            return match submission {
                Submission::Complete(result) => {
                    Some(tool_reply(id, modern, identity, name, result))
                }
                Submission::Deferred => None,
                Submission::Busy => Some(error(id, -32603, "Tool execution queue is full", None)),
            };
        }
        _ => return None,
    };
    Some(result_reply(id, modern, method, identity, result))
}

fn tool_reply(
    id: &Value,
    modern: bool,
    identity: &Value,
    name: &str,
    result: Option<Value>,
) -> Reply<'static> {
    match result {
        Some(result) => result_reply(id, modern, "tools/call", identity, result),
        None => error(id, -32602, format!("Tool {name} not found"), None),
    }
}

fn result_reply(
    id: &Value,
    modern: bool,
    method: &str,
    identity: &Value,
    mut result: Value,
) -> Reply<'static> {
    if modern {
        let Some(result) = result.as_object_mut() else {
            return error(id, -32603, "Internal error", None);
        };
        result.insert("resultType".into(), json!("complete"));
        let ttl = match method {
            "server/discover" | "tools/list" => Some(300_000),
            "resources/list" | "resources/templates/list" => Some(0),
            "resources/read" => Some(86_400_000),
            _ => None,
        };
        if let Some(ttl) = ttl {
            result.insert("ttlMs".into(), json!(ttl));
            result.insert("cacheScope".into(), json!("private"));
        }
        result.insert("_meta".into(), json!({SERVER_INFO:identity}));
    }
    Reply::Value(json!({"result":result,"jsonrpc":"2.0","id":id}))
}

fn initialization_issues(params: &Value) -> Option<String> {
    let mut issues = Vec::new();
    for (field, expected) in [
        ("protocolVersion", "string"),
        ("capabilities", "object"),
        ("clientInfo", "object"),
    ] {
        let actual = params.get(field);
        if value_type(actual) != expected {
            issues.push(type_issue(&["params", field], expected, actual));
        }
    }
    if let Some(info) = params.get("clientInfo").filter(|info| info.is_object()) {
        for field in ["name", "version"] {
            let actual = info.get(field);
            if !actual.is_some_and(Value::is_string) {
                issues.push(type_issue(
                    &["params", "clientInfo", field],
                    "string",
                    actual,
                ));
            }
        }
    }
    (!issues.is_empty()).then(|| format_issues(issues))
}

fn unsupported_version(id: &Value, requested: Option<&str>) -> Reply<'static> {
    let requested = requested.unwrap_or("unknown");
    error(
        id,
        -32022,
        format!("Unsupported protocol version: {requested}"),
        Some(json!({"supported":[MODERN_VERSION],"requested":requested})),
    )
}

fn normalize_request_id(value: &Value) -> Option<Value> {
    if value.is_string() {
        return Some(value.clone());
    }
    value
        .as_f64()
        .filter(|number| number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0)
        .map(|number| json!(number as i64))
}

fn value_type(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn type_message(expected: &str, actual: Option<&Value>) -> String {
    format!(
        "Invalid input: expected {expected}, received {}",
        value_type(actual)
    )
}

fn type_issue(path: &[&str], expected: &str, actual: Option<&Value>) -> Value {
    type_issue_for_kind(path, expected, value_type(actual))
}

fn type_issue_for_kind(path: &[&str], expected: &str, kind: &str) -> Value {
    json!({"expected":expected,"code":"invalid_type","path":path,"message":format!("Invalid input: expected {expected}, received {kind}")})
}

fn format_issues(issues: Vec<Value>) -> String {
    serde_json::to_string_pretty(&issues).unwrap_or_default()
}

fn error(id: &Value, code: i32, message: impl Into<String>, data: Option<Value>) -> Reply<'static> {
    Reply::Value(error_value(id, code, message, data))
}

fn error_value(id: &Value, code: i32, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut error = json!({"code":code,"message":message.into()});
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({"jsonrpc":"2.0","id":id,"error":error})
}
