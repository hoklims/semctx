use context_scoring::{clamp01, compute_confidence, reachability_score, role_match_score};
use serde_json::Value;

fn number(value: &Value) -> f64 {
    match value.get("$num").and_then(Value::as_str) {
        Some("NaN") => f64::NAN,
        Some("Infinity") => f64::INFINITY,
        Some("-Infinity") => f64::NEG_INFINITY,
        Some("-0") => -0.0,
        Some(marker) => panic!("unknown rust-anything number marker: {marker}"),
        None => value.as_f64().expect("recorded number"),
    }
}

#[test]
fn replays_typescript_scoring_cases_exactly() {
    let mut replayed = 0;
    for (index, line) in include_str!("fixtures/cases.jsonl").lines().enumerate() {
        let case: Value = serde_json::from_str(line).expect("rust-anything case");
        let function = case["fn"].as_str().expect("recorded function name");
        let args = case["args"].as_array().expect("recorded arguments");
        let actual = match (function, args.as_slice()) {
            ("clamp01", [value]) => clamp01(number(value)),
            ("computeConfidence", [authority, freshness, kinds]) => {
                compute_confidence(number(authority), number(freshness), number(kinds))
            }
            ("roleMatchScore", [index, count]) => role_match_score(number(index), number(count)),
            ("reachabilityScore", [distance]) => {
                let hop = if distance["$undefined"] == true {
                    None
                } else {
                    Some(number(distance))
                };
                reachability_score(hop)
            }
            _ => panic!("unexpected function or arity at case {}", index + 1),
        }
        .expect("recorded scoring call succeeds");
        let expected = number(&case["ok"]);
        assert!(
            (expected.is_nan() && actual.is_nan()) || actual.to_bits() == expected.to_bits(),
            "{function} case {}: expected {expected:?}, got {actual:?}",
            index + 1
        );
        replayed += 1;
    }
    let recording: Value = serde_json::from_str(include_str!("fixtures/recorded-from.json"))
        .expect("recording metadata");
    assert_eq!(Some(replayed), recording["cases"].as_u64());
}
