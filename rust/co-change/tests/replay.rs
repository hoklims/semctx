use semctx_co_change::co_changes_from_name_status_log;
use serde_json::{Value, json};

#[test]
fn replays_recorded_bun_contract() {
    let cases = include_str!("cases.jsonl");
    for line in cases.lines() {
        let case: Value = serde_json::from_str(line).expect("recorded JSONL case");
        assert_eq!(case["fn"], "coChangesFromNameStatusLog");
        let log = case["args"][0].as_str().expect("recorded name-status log");
        let paths: Vec<String> =
            serde_json::from_value(case["args"][1].clone()).expect("recorded changed paths");
        let rows = co_changes_from_name_status_log(log, &paths)
            .into_iter()
            .map(|change| {
                let co_changed = change
                    .co_changed
                    .into_iter()
                    .map(|pair| json!({"file": pair.file, "commits": pair.commits}))
                    .collect::<Vec<_>>();
                json!({"file": change.file, "coChanged": co_changed})
            })
            .collect::<Vec<_>>();
        let expected: Vec<Value> =
            serde_json::from_value(case["ok"].clone()).expect("recorded rows");
        assert_eq!(
            serde_json::to_string(&rows).expect("candidate JSON"),
            serde_json::to_string(&expected).expect("recorded JSON"),
            "input: {}",
            case["args"],
        );
    }
}
