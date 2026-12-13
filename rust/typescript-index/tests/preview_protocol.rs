use semctx_typescript_index::{CapturedAnalysisInputs, PinnedPreview, preview_protocol};
use serde_json::{Value, json};
use std::fs;

fn request(root: &std::path::Path) -> Value {
    let mut config: Value = serde_json::from_str(include_str!(
        "../../../packages/core/src/config-defaults-v1.json"
    ))
    .unwrap();
    config["repositoryRoot"] = json!(root);
    json!({"schemaVersion":1,"operation":"capture","config":config,"workers":1})
}

#[test]
fn private_protocol_never_uses_the_legacy_runtime_on_missing_assets() {
    let dir = tempfile::tempdir().unwrap();
    let result = preview_protocol(&request(dir.path()), dir.path());
    assert!(result.unwrap_err().contains("preview compiler unavailable"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn private_workspace_projection_requires_the_same_build_and_package_capture() {
    let dir = tempfile::tempdir().unwrap();
    let make = |sha: &str| PinnedPreview::new(dir.path().into(), sha);
    for bad in ["", "abcd", &"G".repeat(64)] {
        assert!(make(bad).is_err());
    }
    let engine = make(&"A".repeat(64)).unwrap();
    assert_eq!(engine.identity(), format!("sha256:{}", "a".repeat(64)));
    assert!(!engine.available());
    let binding = json!({"compiler":engine.identity(),"package":null});
    let mut inputs = CapturedAnalysisInputs {
        request: json!({"nativePreview":binding}),
        input_hash: String::new(),
        manifest: json!({"nativePreview":binding}),
    };
    let rows = json!({"graph":{"nodes":[{"kind":"repository","id":"repo"}]}});
    let projection = engine.reproject_workspace(&inputs, &rows).unwrap();
    assert_eq!(projection["repositoryId"], "repo");
    assert_eq!(projection["nodes"], json!([]));
    let other = make(&"b".repeat(64)).unwrap();
    assert!(other.reproject_workspace(&inputs, &rows).is_err());
    inputs.request["nativePreview"]["package"] = json!("renamed");
    assert!(engine.reproject_workspace(&inputs, &rows).is_err());
    inputs.request["nativePreview"] = json!({"compiler":engine.identity()});
    inputs.manifest = inputs.request.clone();
    assert!(engine.reproject_workspace(&inputs, &rows).is_err());
}

#[test]
fn qualified_capture_and_noncanonical_requests_are_refused_before_any_compiler() {
    let dir = tempfile::tempdir().unwrap();
    let mut req = request(dir.path());
    req["config"]["version"] = json!(2);
    req["config"]["selectionMode"] = json!("qualified-static-v1");
    req["config"]["analysisProfile"] = json!("public-monorepo-static-v1");
    req["config"]["languages"] = json!({"typescript":"on"});
    assert!(
        preview_protocol(&req, dir.path())
            .unwrap_err()
            .contains("qualified")
    );
    let mut req = request(dir.path());
    req["workers"] = json!(0);
    assert!(
        preview_protocol(&req, dir.path())
            .unwrap_err()
            .contains("workers")
    );
    let mut req = request(dir.path());
    req["schemaVersion"] = json!(2);
    assert!(
        preview_protocol(&req, dir.path())
            .unwrap_err()
            .contains("schema")
    );
    let mut req = request(dir.path());
    req["extra"] = json!(true);
    assert!(
        preview_protocol(&req, dir.path())
            .unwrap_err()
            .contains("request")
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}
