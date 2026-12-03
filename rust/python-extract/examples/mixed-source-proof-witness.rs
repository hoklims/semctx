#[cfg(all(unix, feature = "pinned-lezer"))]
use semctx_python_extract::verify_single_mixed_python_source;
#[cfg(all(unix, feature = "pinned-lezer"))]
use serde_json::{Value, json};
#[cfg(all(unix, feature = "pinned-lezer"))]
use std::{io, path::Path};

#[cfg(all(unix, feature = "pinned-lezer"))]
fn main() {
    let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    let [root, path] = arguments.as_slice() else {
        panic!("expected repository root and tracked Python path");
    };
    let path = path.to_str().expect("expected UTF-8 Python path");
    let observation: Value = serde_json::from_reader(io::stdin().lock()).unwrap();
    let root = Path::new(root).canonicalize().unwrap();
    let mut config: Value =
        serde_json::from_slice(&std::fs::read(root.join(".semctx/config.json")).unwrap()).unwrap();
    config["repositoryRoot"] = json!(root);
    let source = std::fs::read_to_string(root.join(path)).unwrap();
    let prove =
        |observation| verify_single_mixed_python_source(&config, path, &source, observation);
    prove(&observation).unwrap();

    let mut forged = observation.clone();
    forged["discovery"]["files"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|file| file["language"] == "python")
        .unwrap()["content"] = json!("pass\n");
    assert!(
        prove(&forged)
            .unwrap_err()
            .to_string()
            .contains("retained source")
    );

    let mut forged = observation.clone();
    forged["snapshot"]["sidecar"]["discoveryLedger"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["scope"]["language"] == "python")
        .unwrap()["analysisReasons"] = json!(["partial"]);
    assert!(
        prove(&forged)
            .unwrap_err()
            .to_string()
            .contains("discoveryLedger")
    );

    let mut forged = observation.clone();
    let nodes = forged["rows"]["graph"]["nodes"].as_array_mut().unwrap();
    let node = nodes
        .iter_mut()
        .find(|node| node["filePath"] == path && node["kind"] == "function")
        .unwrap();
    node["name"] = json!("forged");
    assert!(
        prove(&forged)
            .unwrap_err()
            .to_string()
            .contains("graph rows")
    );

    let mut forged = observation.clone();
    let python_reference =
        json!({"filePath": path, "startLine": 1, "endLine": 2, "sourceKind": "code"});
    let nodes = forged["rows"]["graph"]["nodes"].as_array_mut().unwrap();
    let type_node = nodes
        .iter_mut()
        .find(|node| node["filePath"] == "src/index.ts" && node["kind"] == "type")
        .unwrap();
    type_node["evidence"]
        .as_array_mut()
        .unwrap()
        .push(python_reference);
    assert!(
        prove(&forged)
            .unwrap_err()
            .to_string()
            .contains("graph rows")
    );

    let mut forged = observation.clone();
    let edges = forged["rows"]["graph"]["edges"].as_array_mut().unwrap();
    let edge = edges
        .iter()
        .find(|edge| edge["from"] == format!("mod:{path}"))
        .unwrap()
        .clone();
    edges.push(edge);
    assert!(
        prove(&forged)
            .unwrap_err()
            .to_string()
            .contains("duplicate identity")
    );

    let mut forged = observation.clone();
    forged["rows"]["claims"][0]["subjectNodeIds"] = json!(["sym:type:src/index.ts:missing"]);
    assert!(
        prove(&forged)
            .unwrap_err()
            .to_string()
            .contains("unresolved claim reference")
    );

    let mut forged = observation.clone();
    forged["rows"]["claims"][0]["evidenceIds"] = json!(["ev:code:src/index.ts:99:99"]);
    assert!(
        prove(&forged)
            .unwrap_err()
            .to_string()
            .contains("unresolved claim reference")
    );

    let mut forged = observation.clone();
    forged["rows"]["claims"][0]["evidenceIds"] = json!([format!("ev:code:{path}:1:2")]);
    assert!(
        prove(&forged)
            .unwrap_err()
            .to_string()
            .contains("Python-backed claim")
    );
}

#[cfg(not(all(unix, feature = "pinned-lezer")))]
fn main() -> Result<(), &'static str> {
    Err("mixed Python source proof requires the pinned extractor on Unix")
}
