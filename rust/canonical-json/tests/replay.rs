use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::Value;

#[test]
fn replays_recorded_plain_json_contract() {
    let mut successes = 0;
    let mut refusals = 0;

    for (line, case) in include_str!("fixtures/cases.jsonl").lines().enumerate() {
        let case: Value = serde_json::from_str(case).expect("recorded JSON");
        let input = case["args"][0].as_str().expect("recorded JSON text");
        match serde_json::from_str(input) {
            Ok(value) => {
                let actual = match case["fn"].as_str() {
                    Some("canonicalJsonText") => canonical_json(&value),
                    Some("digestCanonicalText") => digest_canonical(&value),
                    name => panic!("unknown function {name:?}"),
                };
                assert_eq!(
                    actual.unwrap(),
                    case["ok"].as_str().unwrap(),
                    "case {}",
                    line + 1
                );
                successes += 1;
            }
            Err(_) => {
                assert_eq!(case["error_type"], "TypeError", "case {}", line + 1);
                assert!(case.get("ok").is_none(), "case {}", line + 1);
                refusals += 1;
            }
        }
    }

    assert_eq!((successes, refusals), (362, 430));
}
