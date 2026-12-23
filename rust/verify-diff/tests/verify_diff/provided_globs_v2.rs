use semctx_verify_diff::{ProvidedPathCoverage, VerifyDiffError, compute_provided_globs_v2_diff};
use serde_json::Value;

fn recorded() -> Value {
    serde_json::from_str(include_str!("../fixtures/provided-globs-v2.json")).unwrap()
}

#[test]
fn provided_diff_preserves_recorded_binding_and_coverage_findings() {
    let source = recorded();
    for case in source["cases"].as_array().unwrap() {
        let path = case["path"].as_str().unwrap();
        let coverage = match path {
            "src/lib.rs" => ProvidedPathCoverage::Partial,
            "excluded.rs" => ProvidedPathCoverage::Excluded,
            _ => panic!("unexpected recorded path"),
        };
        assert!(matches!(
            semctx_verify_diff::legacy_modified_hunks(case["diff"].as_str().unwrap().as_bytes()),
            Err(VerifyDiffError::UnsupportedPatch)
        ));
        let report = compute_provided_globs_v2_diff(
            case["diff"].as_str().unwrap().as_bytes(),
            &source["rows"],
            &source["config"],
            |changed| (changed == path).then_some(coverage),
        )
        .unwrap();
        assert_eq!(report.to_string(), case["report"].to_string(), "{path}");
    }
}

#[test]
fn provided_diff_distinguishes_hunkless_input_and_unclassified_scope() {
    let source = recorded();
    let evaluate = |patch: &[u8]| {
        compute_provided_globs_v2_diff(patch, &source["rows"], &source["config"], |_| None)
    };
    let mixed = format!(
        "{}diff --git a/excluded.rs b/excluded.rs\n--- a/excluded.rs",
        source["cases"][0]["diff"].as_str().unwrap(),
    );
    for malformed in [
        mixed.as_str(),
        "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs",
        "diff --git a/src/lib.rs b/src/lib.rs",
        "diff --git a/src/lib.rs b/src/lib.rs\ndiff --git a/excluded.rs b/excluded.rs",
        "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n@@ -3 +3 @@\n-old\n+new\n",
    ] {
        assert!(matches!(
            evaluate(malformed.as_bytes()),
            Err(VerifyDiffError::MalformedProvidedPatch)
        ));
    }
    assert!(matches!(
        evaluate(source["cases"][0]["diff"].as_str().unwrap().as_bytes()),
        Err(VerifyDiffError::UnsupportedPatch)
    ));
    assert!(matches!(
        evaluate(b"diff --git a/new.rs b/new.rs\nnew file mode 100644\n--- /dev/null\n+++ b/new.rs\n@@ -0,0 +1 @@\n+fn new() {}\n"),
        Err(VerifyDiffError::UnsupportedPatch)
    ));
}
