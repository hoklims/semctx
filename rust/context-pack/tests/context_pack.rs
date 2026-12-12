use semctx_context_pack::{PackError, build_sql_context_pack};
use serde_json::{Value, json};

const SQL_CASE: &str = include_str!("fixtures/routed-invariant.stdin");

fn build(input: &Value) -> Result<Value, PackError> {
    build_sql_context_pack(
        &input["rows"],
        &input["taskFrame"],
        input["now"].as_str().unwrap(),
        input["provider"].as_str().unwrap(),
    )
}

#[test]
fn replays_recorded_packs_from_real_bun_index_and_task() {
    for (input, expected) in [
        (SQL_CASE, include_str!("fixtures/routed-invariant.stdout")),
        (
            include_str!("fixtures/unmatched-domain.stdin"),
            include_str!("fixtures/unmatched-domain.stdout"),
        ),
        (
            include_str!("fixtures/bugfix-risk.stdin"),
            include_str!("fixtures/bugfix-risk.stdout"),
        ),
        (
            include_str!("fixtures/security-gates.stdin"),
            include_str!("fixtures/security-gates.stdout"),
        ),
    ] {
        let input = serde_json::from_str(input).unwrap();
        assert_eq!(format!("{}\n", build(&input).unwrap()), expected);
    }
}

#[test]
fn refuses_unsupported_source_and_missing_graph_endpoints() {
    let source: Value = serde_json::from_str(SQL_CASE).unwrap();
    let mut invalid = source.clone();
    invalid["provider"] = json!("cocoindex");
    assert!(matches!(
        build(&invalid),
        Err(PackError::UnsupportedProvider)
    ));
    invalid = source.clone();
    invalid["taskFrame"]["mode"] = json!("undocumented");
    assert!(matches!(build(&invalid), Err(PackError::UnsupportedTask)));
    invalid = source.clone();
    invalid["rows"]["graph"]["nodes"][0]["kind"] = json!("function");
    assert!(matches!(build(&invalid), Err(PackError::UnsupportedFacts)));
    invalid = source.clone();
    invalid["rows"]["graph"]["edges"][0]["to"] = json!("missing");
    assert!(matches!(build(&invalid), Err(PackError::UnsupportedFacts)));
    invalid = source;
    invalid["rows"]["evidence"] = json!([]);
    assert!(matches!(build(&invalid), Err(PackError::MissingEvidence)));
}
