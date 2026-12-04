use semctx_typescript_index::project_ordinary_facts;
use serde_json::{Value, json};

fn batch(facts: &[Value]) -> Value {
    json!({
        "schema_version": 1,
        "profile": "ordinary",
        "terminal": "complete",
        "complete": true,
        "facts": facts,
    })
}

fn node(id: &str, reference: Value) -> Value {
    json!({
        "record": "node",
        "payload": {
            "id": id,
            "kind": "function",
            "name": "call",
            "evidence": [reference],
        },
    })
}

fn edge(kind: &str, from: &str, to: &str) -> Value {
    json!({
        "record": "edge",
        "payload": { "id": "edge:1", "kind": kind, "from": from, "to": to, "evidence": [] },
    })
}

fn reason(input: &Value) -> String {
    project_ordinary_facts(input.to_string().as_bytes()).expect_err("invalid batch was accepted")
}

#[test]
fn rejects_invalid_batch_headers_and_shape() {
    let mut invalid = batch(&[]);
    invalid["schema_version"] = json!(2);
    assert_eq!(
        reason(&invalid),
        "ordinary complete schema-v1 batch required"
    );
    invalid["schema_version"] = json!(1);
    invalid["complete"] = json!(false);
    assert_eq!(
        reason(&invalid),
        "ordinary complete schema-v1 batch required"
    );
    invalid["complete"] = json!(true);
    invalid["profile"] = json!("qualified-static-v1");
    assert_eq!(
        reason(&invalid),
        "ordinary complete schema-v1 batch required"
    );
    invalid["profile"] = json!("ordinary");
    invalid["terminal"] = json!("refused");
    assert_eq!(
        reason(&invalid),
        "ordinary complete schema-v1 batch required"
    );
    assert!(reason(&json!({"facts": []})).contains("missing field"));
    assert!(project_ordinary_facts(b"[".as_slice()).is_err());
}

#[test]
fn rejects_missing_duplicate_or_conflicting_facts() {
    let reference = json!({"sourceKind":"code", "filePath":"src/file.ts"});
    let first = node("function:1", reference.clone());
    assert_eq!(
        reason(&batch(&[first.clone(), first.clone()])),
        "duplicate fact function:1"
    );
    let mut second_ref = reference;
    second_ref["excerpt"] = json!("different text");
    let second = node("function:2", second_ref);
    assert_eq!(
        reason(&batch(&[first.clone(), second.clone()])),
        "conflicting evidence"
    );
    let mut missing_id = first.clone();
    missing_id["payload"]["id"] = Value::Null;
    assert_eq!(reason(&batch(&[missing_id])), "missing id");
    let mut missing_evidence = first.clone();
    missing_evidence["payload"]["evidence"] = Value::Null;
    assert_eq!(reason(&batch(&[missing_evidence])), "missing evidence");
    assert_eq!(
        reason(&batch(&[first, edge("calls", "function:1", "function:2")])),
        "missing graph endpoint"
    );
}

#[test]
fn rejects_invalid_evidence_coordinates() {
    for (reference, expected) in [
        (
            json!({"sourceKind":"document", "filePath":"README.md"}),
            "unsupported evidence kind",
        ),
        (
            json!({"sourceKind":"code", "filePath":"../escape.ts"}),
            "invalid evidence location",
        ),
        (
            json!({"sourceKind":"code", "filePath":"C:\\escape.ts"}),
            "invalid evidence location",
        ),
        (
            json!({"sourceKind":"code", "filePath":"src/file.ts", "startLine":2, "endLine":1}),
            "invalid evidence location",
        ),
        (
            json!({"sourceKind":"code", "filePath":"src/file.ts", "startLine":"2"}),
            "invalid startLine",
        ),
        (
            json!({"sourceKind":"code", "filePath":"src/file.ts", "endLine":0}),
            "invalid endLine",
        ),
    ] {
        assert_eq!(reason(&batch(&[node("function:1", reference)])), expected);
    }
}

#[test]
fn rejects_coverage_from_a_non_test_node() {
    let reference = json!({"sourceKind":"code", "filePath":"src/file.ts"});
    assert_eq!(
        reason(&batch(&[
            node("function:1", reference.clone()),
            node("function:2", reference),
            edge("covers", "function:1", "function:2"),
        ])),
        "invalid coverage source"
    );
}
