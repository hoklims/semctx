use semctx_context_pack::{PackError, build_sql_context_pack, render_context_pack};
use serde_json::{Value, json};

const CAPTURE: &str = include_str!("fixtures/context-artifacts.jsonl");

#[test]
fn renders_exact_json_and_markdown_bytes_persisted_by_bun() {
    for case in CAPTURE.lines() {
        let case: Value = serde_json::from_str(case).unwrap();
        let input = &case["input"];
        let pack = build_sql_context_pack(
            &input["rows"],
            &input["taskFrame"],
            input["now"].as_str().unwrap(),
            "none",
        )
        .unwrap();
        let rendered = render_context_pack(&pack).unwrap();
        let expected = &case["expected"];
        assert_eq!(rendered.file_stem, expected["fileStem"]);
        assert_eq!(rendered.database_payload, expected["databasePayload"]);
        assert_eq!(rendered.json, expected["json"]);
        assert_eq!(rendered.markdown, expected["markdown"]);
    }
}

#[test]
fn refuses_noncanonical_file_identity_and_rounds_authority_as_javascript() {
    let case: Value = serde_json::from_str(CAPTURE.lines().next().unwrap()).unwrap();
    let mut pack: Value =
        serde_json::from_str(case["expected"]["databasePayload"].as_str().unwrap()).unwrap();
    pack["hardConstraints"][0]["authority"] = json!(0.125);
    let output = render_context_pack(&pack).unwrap();
    assert!(output.markdown.contains("authority 0.13"));
    pack["taskFrame"]["id"] = json!("NUL");
    pack["meta"]["taskId"] = json!("NUL");
    assert!(matches!(
        render_context_pack(&pack),
        Err(PackError::UnsupportedPack)
    ));
}
