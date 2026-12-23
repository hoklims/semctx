use semctx_verify_diff::{
    VerifyDiffError, compute_verified_python_diff, compute_verified_python_replacement,
};
use serde_json::{Value, json};

const REPLACEMENT: &str = include_str!("../fixtures/python-dirty-replacement.stdin");
const SHORTENING: &str = include_str!("../fixtures/python-dirty-shortening.stdin");

#[test]
fn computes_reports_from_bun_on_rebuilt_dirty_python_facts() {
    for (input, expected, impacted_nodes) in [
        (
            REPLACEMENT,
            include_str!("../fixtures/python-dirty-replacement.stdout"),
            2,
        ),
        (
            SHORTENING,
            include_str!("../fixtures/python-dirty-shortening.stdout"),
            3,
        ),
    ] {
        let input: Value = serde_json::from_str(input).unwrap();
        let patch = input["patch"].as_str().unwrap().as_bytes();
        let result =
            compute_verified_python_replacement(patch, &input["rows"], &input["config"], &[])
                .unwrap();
        assert_eq!(format!("{}\n", result.report), expected);
        assert_eq!(result.impacted_nodes, impacted_nodes);
        assert!(matches!(
            compute_verified_python_diff(patch, &input["rows"], &input["config"], &[]),
            Err(VerifyDiffError::UnsupportedPatch)
        ));
    }
}

#[test]
fn refuses_nonreplacement_unselected_or_unmodeled_python_inputs() {
    let mut input: Value = serde_json::from_str(REPLACEMENT).unwrap();
    let patch = input["patch"].as_str().unwrap().as_bytes().to_vec();
    let insertion = b"diff --git a/service.py b/service.py\nindex 1111111..2222222 100644\n--- a/service.py\n+++ b/service.py\n@@ -0,0 +1 @@\n+# prefix\n";
    assert!(matches!(
        compute_verified_python_replacement(insertion, &input["rows"], &input["config"], &[]),
        Err(VerifyDiffError::UnsupportedPatch)
    ));
    let config = input["config"].clone();
    input["config"]["exclude"] = json!(["service.py"]);
    assert!(matches!(
        compute_verified_python_replacement(&patch, &input["rows"], &input["config"], &[]),
        Err(VerifyDiffError::UnsupportedConfig)
    ));
    input["config"] = config;
    input["rows"]["graph"]["edges"].as_array_mut().unwrap().push(json!({
        "kind": "calls", "from": "sym:function:service.py:service", "to": "sym:function:service.py:service"
    }));
    assert!(matches!(
        compute_verified_python_replacement(&patch, &input["rows"], &input["config"], &[]),
        Err(VerifyDiffError::UnsupportedFacts)
    ));
}
