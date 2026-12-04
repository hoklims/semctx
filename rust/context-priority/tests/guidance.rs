use context_priority::guidance::{PackGuidanceInput, build_pack_guidance};
use serde_json::Value;

#[test]
fn replays_context_pack_guidance() {
    let cases = include_str!("fixtures/guidance-cases.jsonl");
    let metadata: Value =
        serde_json::from_str(include_str!("fixtures/guidance-recorded-from.json")).unwrap();
    assert_eq!(
        Some(cases.lines().count() as u64),
        metadata["cases"].as_u64()
    );
    for (index, line) in cases.lines().enumerate() {
        let case: Value = serde_json::from_str(line).unwrap();
        assert_eq!(case["fn"], "buildPackGuidance");
        let input = serde_json::from_str::<Value>(case["args"][0].as_str().unwrap());
        if case["error_type"] == "SyntaxError" {
            assert!(input.is_err(), "case {}", index + 1);
            continue;
        }
        let input = serde_json::from_value::<PackGuidanceInput>(input.unwrap());
        if case["error_type"] == "TypeError" {
            assert!(input.is_err(), "case {}", index + 1);
            continue;
        }
        let actual = build_pack_guidance(input.unwrap());
        assert_eq!(
            serde_json::to_string(&actual).unwrap(),
            serde_json::to_string(&case["ok"]).unwrap(),
            "case {}",
            index + 1,
        );
    }
}
