use semctx_observed_diff::{DiffStatus, UnscopedReason};
use semctx_verify_diff::{NodeRangeSide, VerifyDiffError, compute_diff};
use serde_json::{Value, json};

fn facts(path: &str, start: u32, end: u32) -> Value {
    json!({
        "graph": {
            "nodes": [{"id":"fn:guard","kind":"function","name":"guard","filePath":path,
                "tags":["security"],"evidence":[{"startLine":start,"endLine":end}]}],
            "edges": []
        },
        "claims": []
    })
}

fn config() -> Value {
    json!({"version":2,"blockingRules":[{"when":"security_surface_without_verification","severity":"block"}]})
}

#[test]
fn uses_explicit_node_coordinates_for_a_nonadditive_unicode_diff() {
    let patch = "--- a/src/été.ts\n+++ b/src/été.ts\n@@ -3 +8 @@\n-old\n+new\n";
    let rows = facts("src/été.ts", 8, 9);
    let old = compute_diff(patch.as_bytes(), &rows, &config(), NodeRangeSide::Old, &[]).unwrap();
    let new = compute_diff(patch.as_bytes(), &rows, &config(), NodeRangeSide::New, &[]).unwrap();
    assert_eq!(old.report["verdict"], "PASS");
    assert_eq!(old.impacted_nodes, 0);
    assert_eq!(new.report["verdict"], "BLOCK");
    assert_eq!(new.impacted_nodes, 1);
    assert_eq!(new.report["changedFiles"], json!(["src/été.ts"]));
    assert_eq!(new.report["findings"][0]["nodeIds"], json!(["fn:guard"]));
    assert_eq!(new.changes.scope_paths, ["src/été.ts"]);
}

#[test]
fn additions_and_deletions_affect_the_whole_file_on_either_coordinate_side() {
    let rows = facts("guard.ts", 8, 9);
    for patch in [
        "--- /dev/null\n+++ b/guard.ts\n@@ -0,0 +1 @@\n+new\n",
        "--- a/guard.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n",
    ] {
        for side in [NodeRangeSide::Old, NodeRangeSide::New] {
            let result = compute_diff(patch.as_bytes(), &rows, &config(), side, &[]).unwrap();
            assert_eq!(result.report["verdict"], "BLOCK");
            assert_eq!(result.impacted_nodes, 1);
            assert!(result.changes.files[0].whole_file);
        }
    }
}

#[test]
fn retains_both_rename_paths_and_does_not_invent_content_for_a_pure_rename() {
    let rename = b"diff --git a/old.ts b/new.ts\nsimilarity index 100%\nrename from old.ts\nrename to new.ts\n";
    let rows = facts("new.ts", 1, 2);
    let result = compute_diff(rename, &rows, &config(), NodeRangeSide::New, &[]).unwrap();
    assert_eq!(result.report["changedFiles"], json!([]));
    assert_eq!(result.impacted_nodes, 0);
    assert_eq!(result.changes.scope_paths, ["new.ts", "old.ts"]);
    assert_eq!(
        result.changes.unscoped[0].reason,
        UnscopedReason::RenameOnly
    );
    assert_eq!(
        result.report["unknowns"],
        json!([
            "The diff names paths with no content hunks (rename, binary or mode-only change); their contents were not compared:new.ts, old.ts."
        ])
    );
    let edited = [
        rename.as_slice(),
        b"--- a/old.ts\n+++ b/new.ts\n@@ -1 +1 @@\n-old\n+new\n",
    ]
    .concat();
    let result = compute_diff(&edited, &rows, &config(), NodeRangeSide::New, &[]).unwrap();
    assert_eq!(result.report["verdict"], "BLOCK");
    assert_eq!(result.report["changedFiles"], json!(["new.ts"]));
    assert_eq!(result.changes.files[0].old_path.as_deref(), Some("old.ts"));
    assert_eq!(result.changes.files[0].status, DiffStatus::Renamed);
}

#[test]
fn refuses_every_noncontent_block_even_when_mixed_with_analyzed_content() {
    let valid = b"--- a/guard.ts\n+++ b/guard.ts\n@@ -1 +1 @@\n-old\n+new\n";
    let rows = facts("guard.ts", 1, 2);
    for metadata in [
        "Binary files a/opaque.ts and b/opaque.ts differ\n",
        "old mode 100644\nnew mode 100755\n",
        "new file mode 100644\n",
        "deleted file mode 100644\n",
        "similarity index 100%\ncopy from old.ts\ncopy to opaque.ts\n",
        "unknown metadata\n",
    ] {
        let block = format!("diff --git a/opaque.ts b/opaque.ts\n{metadata}");
        for patch in [
            block.as_bytes().to_vec(),
            [valid.as_slice(), block.as_bytes()].concat(),
        ] {
            assert!(
                matches!(
                    compute_diff(&patch, &rows, &config(), NodeRangeSide::Old, &[]),
                    Err(VerifyDiffError::UnsupportedPatch)
                ),
                "{metadata}"
            );
        }
    }
}

#[test]
fn refuses_malformed_and_duplicate_content_instead_of_dropping_it() {
    let valid = b"--- a/guard.ts\n+++ b/guard.ts\n@@ -1 +1 @@\n-old\n+new\n";
    let rows = facts("guard.ts", 1, 2);
    for patch in [
        b"--- a/guard.ts\n".to_vec(),
        b"--- a/guard.ts\n+++ b/guard.ts\n@@ -1,2 +1 @@\n-old\n+new\n".to_vec(),
        b"@@ -1 +1 @@\n-old\n+new\n".to_vec(),
        b"unexpected input\n".to_vec(),
        [valid.as_slice(), valid.as_slice()].concat(),
        [valid.as_slice(), b"unexpected input\n"].concat(),
    ] {
        assert!(matches!(
            compute_diff(&patch, &rows, &config(), NodeRangeSide::Old, &[]),
            Err(VerifyDiffError::UnsupportedPatch)
        ));
    }
    assert!(matches!(
        compute_diff(valid, &json!({}), &config(), NodeRangeSide::Old, &[]),
        Err(VerifyDiffError::InvalidFacts(_))
    ));
    for config in [
        json!({"version":3,"blockingRules":[]}),
        json!({"version":2,"blockingRules":[{"when":"unknown","severity":"block"}]}),
    ] {
        assert!(matches!(
            compute_diff(valid, &rows, &config, NodeRangeSide::Old, &[]),
            Err(VerifyDiffError::UnsupportedConfig)
        ));
    }
}

#[test]
fn orders_unicode_paths_by_utf16_and_preserves_a_valid_empty_diff() {
    let patch = "--- a/\u{e000}.ts\n+++ b/\u{e000}.ts\n@@ -1 +1 @@\n-a\n+b\n--- a/😀.ts\n+++ b/😀.ts\n@@ -1 +1 @@\n-a\n+b\n";
    let rows = json!({"graph":{"nodes":[],"edges":[]},"claims":[]});
    let result = compute_diff(patch.as_bytes(), &rows, &config(), NodeRangeSide::Old, &[]).unwrap();
    assert_eq!(
        result.report["changedFiles"],
        json!(["😀.ts", "\u{e000}.ts"])
    );
    assert_eq!(result.changes.scope_paths, ["😀.ts", "\u{e000}.ts"]);
    let result = compute_diff(b"", &rows, &config(), NodeRangeSide::Old, &[]).unwrap();
    assert_eq!(result.report["verdict"], "PASS");
    assert_eq!(result.report["changedFiles"], json!([]));
    assert_eq!(
        result.report["unknowns"],
        json!(["No changes detected in the diff."])
    );
}
