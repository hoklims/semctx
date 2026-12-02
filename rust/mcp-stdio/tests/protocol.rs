use semctx_mcp_stdio::serve;
use serde_json::{Value, json};
use std::io::{BufReader, Read, repeat};

fn replies(wire: &[u8]) -> Vec<Value> {
    let mut replies: Vec<Value> = wire
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).expect("JSON-RPC response"))
        .collect();
    replies.sort_by_key(|reply| {
        reply["id"]
            .as_u64()
            .or_else(|| reply["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"].as_u64())
            .expect("numeric request ID")
    });
    replies
}

#[test]
fn replays_recorded_legacy_and_modern_stdio_exchanges() {
    for (input, recording) in [
        (
            include_bytes!("fixtures/legacy.stdin").as_slice(),
            include_bytes!("fixtures/legacy.stdout").as_slice(),
        ),
        (
            include_bytes!("fixtures/modern.stdin").as_slice(),
            include_bytes!("fixtures/modern.stdout").as_slice(),
        ),
        (
            include_bytes!("fixtures/probe-fallback.stdin").as_slice(),
            include_bytes!("fixtures/probe-fallback.stdout").as_slice(),
        ),
        (
            include_bytes!("fixtures/refusals.stdin").as_slice(),
            include_bytes!("fixtures/refusals.stdout").as_slice(),
        ),
        (
            include_bytes!("fixtures/legacy-resources.stdin").as_slice(),
            include_bytes!("fixtures/legacy-resources.stdout").as_slice(),
        ),
        (
            include_bytes!("fixtures/modern-resources.stdin").as_slice(),
            include_bytes!("fixtures/modern-resources.stdout").as_slice(),
        ),
        (
            include_bytes!("fixtures/subscriptions.stdin").as_slice(),
            include_bytes!("fixtures/subscriptions.stdout").as_slice(),
        ),
        (
            include_bytes!("fixtures/envelope-refusals.stdin").as_slice(),
            include_bytes!("fixtures/envelope-refusals.stdout").as_slice(),
        ),
        (
            include_bytes!("fixtures/pinned-envelope.stdin").as_slice(),
            include_bytes!("fixtures/pinned-envelope.stdout").as_slice(),
        ),
        (
            include_bytes!("fixtures/malformed-frames.stdin").as_slice(),
            include_bytes!("fixtures/malformed-frames.stdout").as_slice(),
        ),
    ] {
        let mut output = Vec::new();
        let mut diagnostics = Vec::new();
        serve(
            input,
            &mut output,
            &mut diagnostics,
            "0.4.5",
            &[],
            |_, _| panic!("reference exchanges name no registered tools"),
        )
        .expect("stdio exchange");
        assert_eq!(replies(&output), replies(recording));
        assert!(diagnostics.is_empty());
    }
}

#[test]
fn catalogue_is_preserved_and_only_advertised_tools_dispatch() {
    let tool = json!({"name":"example","inputSchema":{"type":"object"}});
    let result = json!({"content":[{"type":"text","text":"{}"}],"structuredContent":{}});
    let wire = br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"example","arguments":{"value":true}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"missing"}}
"#;
    let mut output = Vec::new();
    let mut observed = Vec::new();
    serve(
        wire.as_slice(),
        &mut output,
        Vec::new(),
        "0.4.5",
        std::slice::from_ref(&tool),
        |name, args| {
            observed.push((name.to_owned(), args));
            Some(result.clone())
        },
    )
    .expect("stdio exchange");
    assert_eq!(observed, [("example".to_owned(), json!({"value":true}))]);
    assert_eq!(
        replies(&output),
        [
            json!({"jsonrpc":"2.0","id":1,"result":{"tools":[tool]}}),
            json!({"jsonrpc":"2.0","id":2,"result":result}),
            json!({"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"Tool missing not found"}}),
        ]
    );
}

#[test]
fn oversized_unterminated_frame_closes_without_a_reply() {
    let wire = BufReader::new(repeat(b'a').take(32 * 1024 * 1024 + 1));
    let mut output = Vec::new();
    let mut diagnostics = Vec::new();
    serve(wire, &mut output, &mut diagnostics, "0.4.5", &[], |_, _| {
        panic!("oversized frame cannot dispatch")
    })
    .expect("stdio exchange");
    assert!(output.is_empty());
    assert_eq!(
        diagnostics,
        b"semctx MCP message exceeds 32 MiB; omit gitDiff to read the diff from Git.\n"
    );
}

#[test]
fn cancelling_a_subscription_releases_capacity() {
    let params = json!({
        "_meta": {
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities":{}
        },
        "notifications":{}
    });
    let listen = |id| {
        format!(
            "{}\n",
            json!({
                "jsonrpc":"2.0","id":id,"method":"subscriptions/listen","params":params
            })
        )
    };
    let mut wire = (1..=1025).map(listen).collect::<String>();
    wire.push_str("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1}}\n");
    wire.push_str(&listen(1026));
    let mut output = Vec::new();
    serve(
        wire.as_bytes(),
        &mut output,
        Vec::new(),
        "0.4.5",
        &[],
        |_, _| None,
    )
    .expect("stdio exchange");
    let replies = replies(&output);
    assert_eq!(replies.len(), 1026);
    assert_eq!(
        replies[1024],
        json!({
            "jsonrpc":"2.0","id":1025,"error":{"code":-32603,"message":"Subscription limit reached"}
        })
    );
    assert_eq!(
        replies[1025]["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        1026
    );
}

#[test]
fn rejects_extra_envelope_fields_and_replays_utf8_and_integer_ids() {
    let wire = b"{\"jsonrpc\":\"2.0\",\"id\":100,\"method\":\"ping\",\"extraneous\":true}\n\
        {\"jsonrpc\":\"2.0\",\"id\":\"invalid-\xFF\",\"method\":\"ping\"}\r\n\
        {\"jsonrpc\":\"2.0\",\"id\":9.0,\"method\":\"ping\"}\n\
        {\"jsonrpc\":\"2.0\",\"id\":-0.0,\"method\":\"ping\"}\n";
    let mut output = Vec::new();
    serve(
        wire.as_slice(),
        &mut output,
        Vec::new(),
        "0.4.5",
        &[],
        |_, _| None,
    )
    .expect("stdio exchange");
    assert_eq!(
        String::from_utf8(output).expect("valid UTF-8 output"),
        "{\"result\":{},\"jsonrpc\":\"2.0\",\"id\":\"invalid-�\"}\n\
        {\"result\":{},\"jsonrpc\":\"2.0\",\"id\":9}\n\
        {\"result\":{},\"jsonrpc\":\"2.0\",\"id\":0}\n"
    );
}
