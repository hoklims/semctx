use semctx_canonical::canonical_json;
use semctx_feedback_report::{FeedbackAnswer, build_feedback_record, matches_record_id};
use serde_json::{Value, json};

fn records() -> impl Iterator<Item = Value> {
    include_str!("feedback-cases.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
}

#[test]
fn recorded_feedback_report_cases_match_exactly() {
    for case in records() {
        let input: Value = serde_json::from_str(case["stdin"].as_str().unwrap()).unwrap();
        let native = build_feedback_record(
            &input["report"],
            input["findingIndex"].as_f64().unwrap(),
            FeedbackAnswer {
                outcome: input["outcome"].as_str().unwrap(),
                reason: input["reason"].as_str(),
                note: input["note"].as_str(),
            },
            input["now"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(
            format!("{}\n", canonical_json(&native).unwrap()),
            case["stdout"].as_str().unwrap(),
            "{}",
            case["name"],
        );
    }
}

#[test]
fn stored_identity_binds_report_finding_and_source() {
    let baseline = records().find(|case| case["name"] == "baseline").unwrap();
    let result: Value = serde_json::from_str(baseline["stdout"].as_str().unwrap()).unwrap();
    let record = &result["record"];
    assert!(matches_record_id(record).unwrap());
    for (object, key, replacement) in [
        ("report", "schemaVersion", json!(2)),
        ("finding", "index", json!(1)),
        ("source", "head", json!("unrelated-head")),
    ] {
        let mut altered = record.clone();
        altered[object][key] = replacement;
        assert!(!matches_record_id(&altered).unwrap());
    }
    assert!(!matches_record_id(&json!({})).unwrap());
}
