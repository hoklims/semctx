use semctx_verify_diff::{VerifyDiffError, compute_legacy_additive_range, verify_legacy_diff};
use serde_json::{Value, json};

const SQL_PATCH: &[u8] = b"diff --git a/schema.sql b/schema.sql\nindex 1111111..2222222 100644\n--- a/schema.sql\n+++ b/schema.sql\n@@ -1 +1 @@\n-SELECT 1;\n+SELECT 2;\n";

fn sql_graph() -> Value {
    json!({
        "graph": {
            "nodes": [{"id":"mig:schema.sql","kind":"migration","name":"schema.sql","filePath":"schema.sql","tags":[],"evidence":[{"startLine":1}]}],
            "edges": []
        },
        "claims": []
    })
}

#[test]
fn projects_a_textual_sql_change_against_the_legacy_graph() {
    let report = verify_legacy_diff(
        SQL_PATCH,
        &sql_graph(),
        &json!({"version":1,"blockingRules":[]}),
        &[],
    )
    .unwrap();
    assert_eq!(report["verdict"], "PASS");
    assert_eq!(report["changedFiles"], json!(["schema.sql"]));
    assert_eq!(report["unknowns"], json!([]));
    assert_eq!(report["findings"], json!([]));
}

#[test]
fn refuses_a_mode_change_and_unqualified_inputs() {
    let mode_only = b"diff --git a/schema.sql b/schema.sql\nold mode 100644\nnew mode 100755\n";
    assert!(matches!(
        verify_legacy_diff(
            mode_only,
            &sql_graph(),
            &json!({"version":1,"blockingRules":[]}),
            &[]
        ),
        Err(VerifyDiffError::UnsupportedPatch)
    ));
    assert!(matches!(
        verify_legacy_diff(
            SQL_PATCH,
            &sql_graph(),
            &json!({"version":2,"blockingRules":[]}),
            &[]
        ),
        Err(VerifyDiffError::UnsupportedConfig)
    ));
}

#[test]
fn rejects_content_not_covered_by_a_supported_patch_block() {
    let patch = [SQL_PATCH, b"unexpected input\n"].concat();
    assert!(matches!(
        verify_legacy_diff(
            &patch,
            &sql_graph(),
            &json!({"version":1,"blockingRules":[]}),
            &[]
        ),
        Err(VerifyDiffError::UnsupportedPatch)
    ));
    let duplicate = [SQL_PATCH, SQL_PATCH].concat();
    assert!(matches!(
        verify_legacy_diff(
            &duplicate,
            &sql_graph(),
            &json!({"version":1,"blockingRules":[]}),
            &[]
        ),
        Err(VerifyDiffError::UnsupportedPatch)
    ));
}

#[test]
fn insertion_before_a_node_does_not_touch_its_old_range() {
    let patch = b"diff --git a/schema.sql b/schema.sql\nindex 1111111..2222222 100644\n--- a/schema.sql\n+++ b/schema.sql\n@@ -0,0 +1 @@\n+-- prefix\n";
    let mut rows = sql_graph();
    rows["graph"]["nodes"][0]["tags"] = json!(["security"]);
    let config = json!({"version":1,"blockingRules":[{"when":"security_surface_without_verification","severity":"block"}]});
    let report = verify_legacy_diff(patch, &rows, &config, &[]).unwrap();
    assert_eq!(report["verdict"], "PASS");
    assert_eq!(report["changedFiles"], json!(["schema.sql"]));
    assert_eq!(report["findings"], json!([]));
}

#[test]
fn explicit_range_uses_head_coordinates_and_refuses_old_lines() {
    let patch = b"diff --git a/schema.sql b/schema.sql\nindex 1111111..2222222 100644\n--- a/schema.sql\n+++ b/schema.sql\n@@ -0,0 +1 @@\n+SELECT 1;\n";
    let config = json!({"version":1,"blockingRules":[]});
    let graph = sql_graph();
    let computation = compute_legacy_additive_range(patch, &graph, &config, &[]).unwrap();
    assert_eq!(computation.impacted_nodes, 1);
    assert!(matches!(
        compute_legacy_additive_range(SQL_PATCH, &graph, &config, &[]),
        Err(VerifyDiffError::UnsupportedPatch)
    ));
}
