use semctx_typescript_index::{capture_native_analysis_inputs, extract_native_analysis};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn limits() -> Duration {
    Duration::from_secs(30)
}

#[test]
fn retained_extractor_data_becomes_native_claims_without_a_database() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|error| error.to_string())?;
    let root = root
        .path()
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let source = root.join("entry.ts");
    let content = "export interface Payment { amount: number }\n";
    std::fs::write(&source, content).map_err(|error| error.to_string())?;
    let defaults: Value = serde_json::from_str(include_str!(
        "../../../../packages/core/src/config-defaults-v1.json"
    ))
    .map_err(|error| error.to_string())?;
    let mut config = defaults;
    config["repositoryRoot"] = json!(root);
    let request =
        json!({ "schemaVersion": 1, "operation": "capture", "config": config, "workers": 1 });
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/app-services/src/native-analysis.ts");
    let captured =
        capture_native_analysis_inputs(Command::new("bun").arg(&script), &request, limits())?;
    let result = extract_native_analysis(
        Command::new("bun").arg(&script),
        &captured.request,
        limits(),
    )?;
    assert!(
        result.rows["graph"]["nodes"]
            .as_array()
            .is_some_and(|nodes| {
                nodes
                    .iter()
                    .any(|node| node["name"] == "Payment" && node["kind"] == "interface")
            })
    );
    let claims = result.rows["claims"].as_array().ok_or("missing claims")?;
    assert!(claims.iter().any(|claim| {
        claim["kind"] == "contract"
            && claim["statement"]
                == "Exported interface \"Payment\" is a public, compiler-enforced contract."
    }));
    assert_eq!(result.sidecar["schemaVersion"], 1);
    assert_eq!(result.workspace["schemaVersion"], 1);
    assert!(result.references.is_empty());
    assert!(!root.join(".semctx").exists());
    std::fs::write(&source, "export interface Changed { quantity: number }\n")
        .map_err(|error| error.to_string())?;
    let changed =
        capture_native_analysis_inputs(Command::new("bun").arg(&script), &request, limits())?;
    assert_ne!(changed.input_hash, captured.input_hash);
    let refusal = extract_native_analysis(
        Command::new("bun").arg(&script),
        &captured.request,
        limits(),
    )
    .err()
    .ok_or("changed source must refuse")?;
    assert!(
        refusal.contains("CAPTURE_CHANGED_DURING_ANALYSIS"),
        "{refusal}"
    );
    Ok(())
}

#[test]
fn extractor_failures_and_incomplete_output_never_become_empty_analysis() {
    for (script, expected) in [
        (
            "process.stderr.write('refused'); process.exit(7)",
            "refused",
        ),
        ("process.stdout.write('{')", "invalid extractor response"),
        ("process.stdout.write('{}')", "invalid extractor response"),
        (
            "process.stdout.write('{\"schemaVersion\":2}')",
            "invalid extractor response",
        ),
        ("process.stderr.write('warning')", "warning"),
        (
            "require('node:fs').writeSync(1, Buffer.alloc(128 * 1024 * 1024 + 1))",
            "exceeded the output limit",
        ),
        ("setTimeout(() => {}, 60000)", "timed out"),
    ] {
        let error = extract_native_analysis(
            Command::new("bun").args(["-e", script]),
            &json!({}),
            if expected == "timed out" {
                Duration::from_millis(500)
            } else {
                limits()
            },
        )
        .err()
        .expect("extractor must refuse");
        assert!(error.contains(expected), "{error}");
    }
    let error = extract_native_analysis(
        &mut Command::new("semctx-unavailable-extractor-739812"),
        &json!({}),
        limits(),
    )
    .err()
    .expect("unavailable extractor must refuse");
    assert!(error.contains("unable to start TypeScript extractor"));
}

#[test]
fn input_capture_refuses_malformed_or_misbound_manifests() {
    let response = json!({
        "schemaVersion": 1,
        "analysisInputs": {"domain": "analysis-input-manifest", "manifest": {"config": {}, "files": []}},
        "request": {"schemaVersion": 1, "config": {}, "workers": 1, "discovery": {"files": [], "candidates": []}},
    });
    let mut cases = vec![json!({})];
    for (field, value) in [
        ("schemaVersion", json!(2)),
        (
            "analysisInputs",
            json!({"domain": "unknown", "manifest": {}}),
        ),
        ("request", json!({"schemaVersion": 1})),
    ] {
        let mut invalid = response.clone();
        invalid[field] = value;
        cases.push(invalid);
    }
    let mut wrong_config = response.clone();
    wrong_config["analysisInputs"]["manifest"]["config"] = json!({"repositoryRoot": "another"});
    cases.push(wrong_config);
    for reply in cases {
        let request = json!({"config": {}, "workers": 1, "reply": reply});
        let result = capture_native_analysis_inputs(
            Command::new("bun").args([
                "-e",
                "process.stdout.write(JSON.stringify((await Bun.stdin.json()).reply))",
            ]),
            &request,
            limits(),
        );
        assert!(
            result
                .err()
                .is_some_and(|error| error.contains("invalid input capture response"))
        );
    }
}
