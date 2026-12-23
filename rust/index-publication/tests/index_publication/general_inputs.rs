use semctx_index_publication::{SealInput, assemble_seal};
use serde_json::json;

#[test]
fn a_repository_without_head_keeps_null_git_coordinates_in_its_seal() {
    let digest = format!("sha256:{}", "a".repeat(64));
    let observed = json!({
        "repositoryRoot": "/repository", "headCommit": null,
        "repositoryGraphHash": digest, "semanticModelHash": digest,
        "analysisInputHash": digest, "workingDiffHash": null,
        "planeAIndexSnapshotHash": digest, "storeSchemaVersion": 1,
        "toolVersion": "@semantic-context/app-services@0.4.5",
    });
    let mut indexed = observed.clone();
    indexed["schemaVersion"] = json!(2);
    indexed["capturedAt"] = json!("2026-12-07T00:00:00.000Z");
    indexed["observedHunkIndexHash"] = json!(digest);
    indexed["attestationSetHash"] = json!(digest);
    let value = json!({"current": observed, "indexed": indexed});
    for side in ["current", "indexed"] {
        let mut incomplete = value.clone();
        incomplete[side]
            .as_object_mut()
            .unwrap()
            .remove("headCommit");
        assert!(
            serde_json::from_value::<SealInput>(incomplete).is_err(),
            "headCommit must be present in {side}"
        );
    }
    let input = serde_json::from_value::<SealInput>(value);
    assert!(
        input.is_ok(),
        "nullable repository coordinates must be accepted"
    );
    let seal = assemble_seal(&input.unwrap()).unwrap();
    assert!(seal["headAtCapture"].is_null());
    assert!(seal["indexedHeadCommit"].is_null());
    assert!(seal["workingDiffHash"].is_null());
    assert!(seal["indexedWorkingDiffHash"].is_null());
    assert!(seal["sealHash"].as_str().unwrap().starts_with("sha256:"));
}
