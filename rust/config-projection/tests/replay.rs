use semctx_config_projection::{ConfigProjection, project_config};
use serde_json::Value;

#[test]
fn replays_recorded_config_projections_exactly() {
    let mut replayed = 0;
    for (index, line) in include_str!("fixtures/cases.jsonl").lines().enumerate() {
        let case: Value = serde_json::from_str(line).expect("rust-anything case");
        assert_eq!(case["fn"], "projectConfig");
        let [source] = case["args"]
            .as_array()
            .expect("recorded arguments")
            .as_slice()
        else {
            panic!("unexpected arity at case {}", index + 1);
        };
        let source = source.as_str().expect("recorded config source");
        let expected = case["ok"].as_str().expect("recorded projection");
        match project_config(source) {
            ConfigProjection::Parsed(config) => {
                assert!(
                    !expected.is_empty(),
                    "expected fallback at case {}",
                    index + 1
                );
                assert_eq!(
                    config.into_json().to_string(),
                    expected,
                    "case {}",
                    index + 1
                );
            }
            ConfigProjection::UseReference => {
                assert!(
                    expected.is_empty(),
                    "expected projection at case {}",
                    index + 1
                );
            }
        }
        replayed += 1;
    }
    let recording: Value = serde_json::from_str(include_str!("fixtures/recorded-from.json"))
        .expect("recording metadata");
    assert_eq!(Some(replayed), recording["cases"].as_u64());
}
