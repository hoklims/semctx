use semctx_setup_selection::{
    DiscoveryObservation, SetupSelectionConfig, summarize_setup_selection,
};
use serde_json::Value;

#[test]
fn replays_setup_selection_recordings() {
    let mut matched = 0;
    let mut refused = 0;
    for (index, line) in include_str!("cases.jsonl").lines().enumerate() {
        let case: Value = serde_json::from_str(line).unwrap();
        let mut observation = case["args"][1].clone();
        if let Some(candidates) = observation
            .get_mut("candidates")
            .and_then(Value::as_array_mut)
        {
            for candidate in candidates {
                if candidate.get("analysisOutcome")
                    == Some(&serde_json::json!({"$undefined": true}))
                {
                    candidate.as_object_mut().unwrap().remove("analysisOutcome");
                }
            }
        }
        let observed = serde_json::from_value::<DiscoveryObservation>(observation);
        if let Some(expected) = case.get("ok") {
            let config: SetupSelectionConfig =
                serde_json::from_value(case["args"][0].clone()).unwrap();
            let actual = summarize_setup_selection(&config, &observed.unwrap());
            assert_eq!(&actual, expected, "record {}", index + 1);
            matched += 1;
        } else {
            assert!(
                observed.is_err(),
                "malformed observation at record {}",
                index + 1
            );
            refused += 1;
        }
    }
    assert_eq!((matched, refused), (36, 89));
}
