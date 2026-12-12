use semctx_observed_diff::{ObservedIndexError, observed_index_from_patch};
use serde_json::Value;

#[test]
fn replays_real_tracked_patch_through_index_hash() -> Result<(), serde_json::Error> {
    let fixture: Value = serde_json::from_str(include_str!("index/tracked-patch.json"))?;
    let input = &fixture["input"];
    let patch: Vec<u8> = serde_json::from_value(input["patch"].clone())?;
    assert_eq!(
        observed_index_from_patch(
            input["repositoryIdentity"].as_str().unwrap(),
            input["workingDiffHash"].as_str(),
            &patch,
        )
        .expect("valid captured patch"),
        fixture["expected"],
    );
    Ok(())
}

#[test]
fn refuses_malformed_and_duplicate_observed_hunks() {
    let incomplete = b"--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n";
    assert_eq!(
        observed_index_from_patch("repo:fixture", None, incomplete),
        Err(ObservedIndexError::Patch(
            "Error: observed diff hunk body does not match declared ranges for x".into()
        )),
    );

    let complete = b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n";
    assert_eq!(
        observed_index_from_patch("repo:fixture", None, &complete.repeat(2)),
        Err(ObservedIndexError::DuplicateHunk),
    );
}
