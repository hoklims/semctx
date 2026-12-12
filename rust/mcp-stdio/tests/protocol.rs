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

#[test]
fn raw_utf16_refusals_match_recorded_wire_and_leave_the_next_probe_healthy() {
    let catalogue = [json!({"name":"bad�😀�/\"\u{8}","inputSchema":{"type":"object"}})];
    for line in include_str!("fixtures/raw-utf16-refusals.jsonl").lines() {
        let case: Value = serde_json::from_str(line).expect("raw UTF-16 case fixture");
        let name = case["name"].as_str().unwrap();
        let modern = case["protocol"] == "2026-07-28";
        let meta = json!({
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {}
        });
        let mut wire = String::new();
        let legacy_setup = !modern && case["opening"] != true;
        let modern_setup = case["modern_setup"] == true;
        if legacy_setup {
            wire.push_str("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{},\"clientInfo\":{\"name\":\"proof\",\"version\":\"1\"}}}\n");
            wire.push_str("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n");
        }
        if modern_setup {
            wire.push_str(
                &json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":meta}})
                    .to_string(),
            );
            wire.push('\n');
        }
        let established_setup = case["established_setup"] == true;
        if established_setup {
            wire.push_str(
                &json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":meta}})
                    .to_string(),
            );
            wire.push('\n');
        }
        wire.push_str(case["wire"].as_str().unwrap());
        wire.push('\n');
        let mut probe = json!({"jsonrpc":"2.0","id":10,"method":"tools/list","params":{}});
        if modern {
            probe["params"]["_meta"] = meta;
        }
        wire.push_str(&probe.to_string());
        wire.push('\n');

        let mut output = Vec::new();
        serve(
            wire.as_bytes(),
            &mut output,
            Vec::new(),
            "0.4.5",
            &catalogue,
            |_, _| panic!("malformed name dispatched to a registered tool in {name}"),
        )
        .expect("raw UTF-16 stdio exchange");
        let output = String::from_utf8(output).unwrap();
        let mut lines = output
            .lines()
            .skip(usize::from(legacy_setup || modern_setup) + usize::from(established_setup));
        if let Some(expected) = case["wireReply"].as_str() {
            assert_eq!(lines.next(), Some(expected), "{name}");
        }
        let probe: Value =
            serde_json::from_str(lines.next().expect("next probe response")).unwrap();
        assert_eq!(probe["id"], 10, "{name}");
        assert_eq!(probe["result"]["tools"], json!(catalogue), "{name}");
        assert_eq!(lines.next(), None, "{name}");
    }
}

#[test]
fn raw_unknown_tool_streams_a_long_refusal_with_bounded_writes() {
    struct BoundedWrites {
        bytes: usize,
        largest: usize,
    }

    impl std::io::Write for BoundedWrites {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.bytes += data.len();
            self.largest = self.largest.max(data.len());
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let name = "x".repeat(512 * 1024);
    let args = "0,".repeat(65_536);
    let wire = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\\ud800\",\"arguments\":{{\"unknown\":[{args}0]}}}}}}\n"
    );
    let mut output = BoundedWrites {
        bytes: 0,
        largest: 0,
    };
    serve(
        wire.as_bytes(),
        &mut output,
        Vec::new(),
        "0.4.5",
        &[],
        |_, _| panic!("unregistered raw name cannot submit a call"),
    )
    .expect("long terminal refusal");
    assert!(output.bytes > name.len());
    assert!(output.largest <= 8 * 1024);
}

#[test]
fn raw_refusal_preserves_admission_with_large_unconsumed_metadata() {
    let extra = "x".repeat(128 * 1024);
    let probe = r#"{"jsonrpc":"2.0","id":10,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#;
    let catalogue = [json!({"name":"example","inputSchema":{"type":"object"}})];
    for (capabilities, expected) in [
        (
            "{}",
            r#"{"jsonrpc":"2.0","id":9,"error":{"code":-32602,"message":"Tool \ud800 not found"}}"#,
        ),
        (
            "false",
            r#"{"jsonrpc":"2.0","id":9,"error":{"code":-32602,"message":"Invalid _meta envelope for protocol revision 2026-07-28: io.modelcontextprotocol/clientCapabilities: Invalid input: expected object, received boolean","data":{"envelope":{"key":"io.modelcontextprotocol/clientCapabilities","problem":"Invalid input: expected object, received boolean"}}}}"#,
        ),
    ] {
        let wire = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{{\"name\":\"\\ud800\",\"_meta\":{{\"io.modelcontextprotocol/protocolVersion\":\"2026-07-28\",\"io.modelcontextprotocol/clientCapabilities\":{capabilities},\"private-inert\":\"{extra}\"}}}}}}\n{probe}\n"
        );
        let mut output = Vec::new();
        serve(
            wire.as_bytes(),
            &mut output,
            Vec::new(),
            "0.4.5",
            &catalogue,
            |_, _| panic!("malformed name dispatched to a registered tool"),
        )
        .expect("raw refusal with ignored metadata");
        let text = String::from_utf8(output).unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some(expected));
        let probe: Value = serde_json::from_str(lines.next().expect("next probe")).unwrap();
        assert_eq!(probe["id"], 10);
        assert_eq!(probe["result"]["tools"], json!(catalogue));
        assert_eq!(lines.next(), None);
    }
}

#[test]
fn raw_malformed_metadata_streams_all_established_diagnostics_and_leaves_the_next_probe_healthy() {
    struct Witness {
        lines: [usize; 4],
        line_index: usize,
        largest: usize,
        last_line: Vec<u8>,
    }
    impl std::io::Write for Witness {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.largest = self.largest.max(data.len());
            for byte in data {
                if *byte == b'\n' {
                    self.line_index += 1;
                } else {
                    self.lines[self.line_index] += 1;
                    if self.line_index == 3 {
                        self.last_line.push(*byte);
                    }
                }
            }
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let meta = r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;
    let discovery = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{{"_meta":{meta}}}}}"#
    );
    let list = |id| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/list","params":{{"_meta":{meta}}}}}"#
        )
    };
    let sizes = format!("[{}true]", "true,".repeat(49_999));
    let invalid = format!(
        r#"{{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{{"name":"\ud800","_meta":{{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{{}},"io.modelcontextprotocol/clientInfo":{{"name":"test","version":"1","icons":[{{"src":"x","sizes":{sizes}}}]}}}}}}}}"#
    );
    let wire = format!("{discovery}\n{}\n{invalid}\n{}\n", list(2), list(11));
    let catalogue = [json!({"name":"�","inputSchema":{"type":"object"}})];
    let mut witness = Witness {
        lines: [0; 4],
        line_index: 0,
        largest: 0,
        last_line: Vec::new(),
    };
    serve(
        wire.as_bytes(),
        &mut witness,
        Vec::new(),
        "0.4.5",
        &catalogue,
        |_, _| panic!("malformed tool name dispatched"),
    )
    .unwrap();
    assert_eq!(witness.lines[2], 2_500_116);
    assert_eq!(witness.line_index, 4);
    assert!(witness.largest <= 8 * 1024);
    let probe: Value = serde_json::from_slice(&witness.last_line).unwrap();
    assert_eq!(probe["id"], 11);
    assert_eq!(probe["result"]["tools"], json!(catalogue));
}

#[test]
fn raw_malformed_tools_with_large_object_id_leave_both_eras_healthy() {
    let catalogue = [json!({"name":"�","inputSchema":{"type":"object"}})];
    let meta = r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;
    let id = format!(r#"{{"values":[{}0]}}"#, "0,".repeat(80_000));
    for modern in [false, true] {
        let (setup, params) = if modern {
            (String::new(), format!(r#"{{"_meta":{meta}}}"#))
        } else {
            (
                concat!(
                    "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{},\"clientInfo\":{\"name\":\"proof\",\"version\":\"1\"}}}\n",
                    "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n"
                ).into(),
                "{}".to_owned(),
            )
        };
        let request = format!(
            r#"{{"jsonrpc":"2.0","method":"tools/call","params":{{"name":"\ud800","_meta":{meta}}},"id":{id}}}"#,
        );
        let probe =
            format!(r#"{{"jsonrpc":"2.0","id":10,"method":"tools/list","params":{params}}}"#);
        let wire = format!("{setup}{request}\n{probe}\n");
        let mut output = Vec::new();
        serve(
            wire.as_bytes(),
            &mut output,
            Vec::new(),
            "0.4.5",
            &catalogue,
            |_, _| panic!("request with invalid object id dispatched"),
        )
        .unwrap();
        let text = String::from_utf8(output).unwrap();
        let mut lines = text.lines().skip(usize::from(!modern));
        let probe: Value = serde_json::from_str(lines.next().expect("next probe")).unwrap();
        assert_eq!(probe["id"], 10);
        assert_eq!(probe["result"]["tools"], json!(catalogue));
        assert_eq!(lines.next(), None);
    }
}
