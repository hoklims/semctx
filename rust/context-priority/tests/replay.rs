use context_priority::{PriorityBatch, evaluate_priority_batch};
use serde_json::Value;

#[test]
fn replays_typescript_priority_cases() {
    let mut replayed = 0;
    for (index, line) in include_str!("fixtures/cases.jsonl").lines().enumerate() {
        let case: Value = serde_json::from_str(line).expect("rust-anything case");
        assert_eq!(case["fn"], "evaluatePriorityBatch");
        let batch_json = case["args"][0].as_str().expect("batch input string");
        let batch = serde_json::from_str::<PriorityBatch>(batch_json);
        if case["error_type"] == "SyntaxError" {
            let error = batch
                .err()
                .expect("malformed batch JSON must fail before ranking");
            assert!(
                error.is_syntax() || error.is_eof(),
                "priority input {}",
                index + 1
            );
        } else {
            let batch = batch.expect("typed batch");
            let actual = evaluate_priority_batch(&batch).expect("rank claims");
            let actual = serde_json::to_value(actual).expect("reprioritization report");
            assert_exact(
                &actual,
                &case["ok"],
                &format!("priority case {}", index + 1),
            );
        }
        replayed += 1;
    }
    let metadata: Value = serde_json::from_str(include_str!("fixtures/recorded-from.json"))
        .expect("recording metadata");
    assert_eq!(Some(replayed), metadata["cases"].as_u64());
}

fn assert_exact(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => {
            assert_eq!(
                actual.keys().collect::<Vec<_>>(),
                expected.keys().collect::<Vec<_>>(),
                "{path}"
            );
            for (key, value) in expected {
                assert_exact(&actual[key], value, &format!("{path}.{key}"));
            }
        }
        (Value::Array(actual), Value::Array(expected)) => {
            assert_eq!(actual.len(), expected.len(), "{path}");
            for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
                assert_exact(actual, expected, &format!("{path}[{index}]"));
            }
        }
        (Value::Number(actual), Value::Number(expected)) => {
            assert_eq!(
                actual.as_f64().map(f64::to_bits),
                expected.as_f64().map(f64::to_bits),
                "{path}"
            );
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}
