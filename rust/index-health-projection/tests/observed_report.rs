use semctx_canonical::canonical_json;
use semctx_index_health_projection::project_index_health_data;
use serde_json::{Value, from_str, json};

#[test]
fn projects_observed_index_health_and_reuses_its_cursor() {
    let report: Value = from_str(include_str!("fixtures/initialized-v1.json")).unwrap();
    let examples = [
        (json!({}), include_str!("fixtures/initialized-summary.json")),
        (
            json!({"section": "candidates", "limit": 1}),
            include_str!("fixtures/initialized-page1.json"),
        ),
    ];
    let mut cursor = Value::Null;
    for (request, expected) in examples {
        let actual = project_index_health_data(report.clone(), request).unwrap();
        assert_eq!(
            canonical_json(&actual["report"]).unwrap(),
            expected.trim_end()
        );
        cursor = actual["report"]["page"]["nextCursor"].clone();
    }
    assert!(cursor.is_string());
    let next = project_index_health_data(
        report,
        json!({"section": "candidates", "limit": 1, "cursor": cursor}),
    )
    .unwrap();
    assert_eq!(
        canonical_json(&next["report"]).unwrap(),
        include_str!("fixtures/initialized-page2.json").trim_end()
    );
}
