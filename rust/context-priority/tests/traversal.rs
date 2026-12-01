use context_priority::traversal::{PackGraph, traverse_pack_graph};
use serde_json::Value;

#[test]
fn replays_context_pack_graph_traversal() {
    let cases = include_str!("fixtures/traversal-cases.jsonl");
    let metadata: Value =
        serde_json::from_str(include_str!("fixtures/traversal-recorded-from.json")).unwrap();
    assert_eq!(
        Some(cases.lines().count() as u64),
        metadata["cases"].as_u64()
    );
    for (index, line) in cases.lines().enumerate() {
        let case: Value = serde_json::from_str(line).unwrap();
        assert_eq!(case["fn"], "traversePackGraph");
        let input = serde_json::from_str::<Value>(case["args"][0].as_str().unwrap());
        if case["error_type"] == "SyntaxError" {
            assert!(input.is_err(), "case {}", index + 1);
            continue;
        }
        let input = serde_json::from_value::<PackGraph>(input.unwrap());
        if case["error_type"] == "TypeError" {
            assert!(input.is_err(), "case {}", index + 1);
            continue;
        }
        let graph = input.unwrap();
        assert_eq!(
            serde_json::to_string(&traverse_pack_graph(&graph)).unwrap(),
            serde_json::to_string(&case["ok"]).unwrap(),
            "case {}",
            index + 1,
        );
    }
}
