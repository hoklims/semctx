use semctx_verify_diff::{VerifyDiffError, compute_globs_v2_clean_diff, verify_legacy_diff};
use serde_json::{Value, json};

fn recorded() -> (Value, Value, Value) {
    let source: Value = serde_json::from_str(include_str!("../fixtures/empty-diff.stdin")).unwrap();
    let mut config = source["config"].clone();
    config["version"] = json!(2);
    config["selectionMode"] = json!("globs-v1");
    let expected = serde_json::from_str(include_str!("../fixtures/empty-diff.stdout")).unwrap();
    (source["rows"].clone(), config, expected)
}

#[test]
fn empty_globs_v2_computes_the_historical_report_without_legacy_admission() {
    let (rows, config, expected) = recorded();
    assert_eq!(
        compute_globs_v2_clean_diff(b"", &rows, &config).unwrap(),
        expected
    );
    assert!(matches!(
        verify_legacy_diff(b"", &rows, &config, &[]),
        Err(VerifyDiffError::UnsupportedConfig)
    ));
}

#[test]
fn clean_admission_refuses_changed_and_qualified_inputs() {
    let (rows, mut config, _) = recorded();
    assert!(matches!(
        compute_globs_v2_clean_diff(b"diff --git a/src/lib.rs b/src/lib.rs", &rows, &config),
        Err(VerifyDiffError::UnsupportedPatch)
    ));
    config["selectionMode"] = json!("qualified-static-v1");
    config["analysisProfile"] = json!("public-monorepo-static-v1");
    assert!(matches!(
        compute_globs_v2_clean_diff(b"", &rows, &config),
        Err(VerifyDiffError::UnsupportedConfig)
    ));
    config["selectionMode"] = json!("globs-v1");
    config.as_object_mut().unwrap().remove("analysisProfile");
    config["version"] = json!(1);
    assert!(matches!(
        compute_globs_v2_clean_diff(b"", &rows, &config),
        Err(VerifyDiffError::UnsupportedConfig)
    ));
}
