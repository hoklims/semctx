use semctx_context_pack::{PackError, build_typescript_context_pack, render_context_pack};
use serde_json::{Value, json};

const CAPTURE: &str = include_str!("fixtures/typescript-artifacts.jsonl");

#[test]
fn renders_exact_artifacts_for_bun_indexed_typescript_declarations() {
    for case in CAPTURE.lines() {
        let case: Value = serde_json::from_str(case).unwrap();
        let input = &case["input"];
        let pack = build_typescript_context_pack(
            &input["rows"],
            &input["taskFrame"],
            input["now"].as_str().unwrap(),
            "none",
        )
        .unwrap();
        let rendered = render_context_pack(&pack).unwrap();
        let expected = &case["expected"];
        assert_eq!(rendered.file_stem, expected["fileStem"], "{}", case["name"]);
        assert_eq!(
            rendered.database_payload, expected["databasePayload"],
            "{}",
            case["name"]
        );
        assert_eq!(rendered.json, expected["json"], "{}", case["name"]);
        assert_eq!(rendered.markdown, expected["markdown"], "{}", case["name"]);
    }
}

#[test]
fn refuses_other_providers_claims_executable_edges_and_unbound_evidence() {
    let capture: Value = serde_json::from_str(CAPTURE.lines().next().unwrap()).unwrap();
    let input = &capture["input"];
    let task = &input["taskFrame"];
    let now = input["now"].as_str().unwrap();
    let mut rows = input["rows"].clone();
    assert!(matches!(
        build_typescript_context_pack(&rows, task, now, "cocoindex"),
        Err(PackError::UnsupportedProvider)
    ));
    rows["claims"] = json!([{"id":"claim:test","kind":"behavior"}]);
    assert!(matches!(
        build_typescript_context_pack(&rows, task, now, "none"),
        Err(PackError::UnsupportedFacts)
    ));
    rows["claims"] = json!([]);
    rows["graph"]["edges"].as_array_mut().unwrap().push(json!({
        "id":"call:test","kind":"calls","from":"sym:function:billing.ts:accountDiscount",
        "to":"sym:function:billing.ts:invoiceTotal","evidence":[],"metadata":{}
    }));
    assert!(matches!(
        build_typescript_context_pack(&rows, task, now, "none"),
        Err(PackError::UnsupportedFacts)
    ));
    rows["graph"]["edges"].as_array_mut().unwrap().pop();
    let saved = rows["evidence"].clone();
    rows["evidence"][0]["sourceKind"] = json!("test");
    assert!(matches!(
        build_typescript_context_pack(&rows, task, now, "none"),
        Err(PackError::UnsupportedFacts)
    ));
    rows["evidence"] = saved;
    rows["evidence"].as_array_mut().unwrap().remove(0);
    assert!(matches!(
        build_typescript_context_pack(&rows, task, now, "none"),
        Err(PackError::MissingEvidence)
    ));
}
