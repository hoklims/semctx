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
fn capture_checks_assets_without_staging_the_sdk() {
    // Isolate the temporary directory settings from every other test. A regular
    // file at the temp root makes an accidental SDK write fail deterministically.
    const CHILD: &str = "SEMCTX_TEST_NO_SDK_TEMP";
    if std::env::var_os(CHILD).is_some() {
        let bundle = std::env::current_dir().unwrap();
        assert!(tempfile::NamedTempFile::new().is_err());
        let engine = PinnedPreview::new(bundle.clone(), &"0".repeat(64)).unwrap();
        assert_eq!(
            engine.serve(&request(&bundle)).unwrap_err(),
            "native compiler does not match the CLI build",
            "capture must check the compiler pin without staging the SDK"
        );
        println!("checked compiler pin");
        return;
    }

    let bundle = tempfile::tempdir().unwrap();
    let root = bundle.path();
    let compiler = root.join(format!("semctx-r0-probe{}", std::env::consts::EXE_SUFFIX));
    fs::write(&compiler, "inert fixture").unwrap();
    fs::write(root.join("case-mode"), "case-sensitive").unwrap();
    fs::create_dir(root.join("typescript-sdk")).unwrap();
    let sdk = root.join("typescript-sdk/sdk-input.json");
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/rust-ts-r0/sdk/sdk-input.json");
    fs::copy(fixture, &sdk).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "capture_checks_assets_without_staging_the_sdk",
            "--nocapture",
        ])
        .current_dir(root)
        .env(CHILD, "1")
        .env("TEMP", &compiler)
        .env("TMP", &compiler)
        .env("TMPDIR", &compiler)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert!(String::from_utf8_lossy(&child.stdout).contains("checked compiler pin"));

    fs::write(&sdk, "modified SDK").unwrap();
    let error = preview_protocol(&request(root), root).unwrap_err();
    assert_eq!(error, "preview SDK digest mismatch");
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

#[test]
fn immutable_extract_refuses_non_capture_bad_pin_and_tampered_sdk() {
    let bundle = tempfile::tempdir().unwrap();
    let root = bundle.path();
    let compiler = root.join(format!("semctx-r0-probe{}", std::env::consts::EXE_SUFFIX));
    fs::write(&compiler, "inert fixture").unwrap();
    fs::write(root.join("case-mode"), "case-sensitive").unwrap();
    fs::create_dir(root.join("typescript-sdk")).unwrap();
    let sdk = root.join("typescript-sdk/sdk-input.json");
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/rust-ts-r0/sdk/sdk-input.json");
    fs::copy(fixture, &sdk).unwrap();

    let engine = PinnedPreview::new(root.to_path_buf(), &"0".repeat(64)).unwrap();

    // Non-ordinary capture operations must be rejected before checking assets.
    let mut partial = request(root);
    partial["operation"] = json!("capture-partial");
    assert_eq!(
        engine
            .capture_and_extract_immutable(&partial, |_| Ok(()))
            .err()
            .as_deref(),
        Some("immutable extraction requires an ordinary capture request")
    );

    // A mismatched compiler pin must fail closed before discovery or callback.
    let mut callback_called = false;
    assert_eq!(
        engine
            .capture_and_extract_immutable(&request(root), |_| {
                callback_called = true;
                Ok(())
            })
            .err()
            .as_deref(),
        Some("native compiler does not match the CLI build")
    );
    assert!(!callback_called);

    // Tampered SDK bytes must still fail closed on SHA-256 mismatch.
    fs::write(&sdk, "modified SDK").unwrap();
    assert_eq!(
        engine
            .capture_and_extract_immutable(&request(root), |_| Ok(()))
            .err()
            .as_deref(),
        Some("preview SDK digest mismatch")
    );
}
