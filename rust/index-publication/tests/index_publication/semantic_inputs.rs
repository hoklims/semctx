use semctx_index_publication::{SealError, observe_empty_model};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

fn scaffold(root: &Path) -> Value {
    let capture: Value =
        serde_json::from_str(include_str!("../fixtures/semantic-scaffold.json")).unwrap();
    let workspace = root.join(".semctx");
    let semantic = workspace.join("semantic");
    fs::create_dir_all(semantic.join("changes")).unwrap();
    fs::create_dir_all(workspace.join("working")).unwrap();
    for (name, value) in capture["files"].as_object().unwrap() {
        fs::write(semantic.join(name), value.as_str().unwrap()).unwrap();
    }
    capture
}

#[test]
fn matches_the_semantic_model_sealed_by_reference_setup() {
    let root = tempfile::tempdir().unwrap();
    let captured = scaffold(root.path());
    assert_eq!(
        captured["model"],
        json!({ "nodes": [], "changes": [], "refinementRelations": [] })
    );
    assert_eq!(captured["diagnostics"], json!([]));
    assert_eq!(captured["duplicateIds"], json!([]));
    assert_eq!(captured["lifecycle"], json!([]));
    assert_eq!(
        observe_empty_model(root.path()).unwrap(),
        captured["fingerprint"]
    );
    fs::write(
        root.path().join(".semctx/semantic/goals.sem"),
        "\u{feff} # Corrected scaffold text\r\n\u{2003}\r\n",
    )
    .unwrap();
    assert_eq!(
        observe_empty_model(root.path()).unwrap(),
        captured["fingerprint"]
    );
}

#[test]
fn refuses_authored_statements_and_lifecycle_pointers() {
    for (path, body) in [
        (
            "semantic/goals.sem",
            "goal goal.checkout\n  statement: Keep orders consistent\n",
        ),
        (
            "semantic/goals.sem",
            "\u{0085}# This is not a DSL comment\n",
        ),
        (
            "semantic/changes/change.checkout.sem",
            "# A non-scaffold entry\n",
        ),
        (
            "working/active-change.sem",
            "# A present pointer is not absent\n",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        scaffold(root.path());
        fs::write(root.path().join(".semctx").join(path), body).unwrap();
        assert_eq!(
            observe_empty_model(root.path()),
            Err(SealError::UnsupportedEvidence),
            "{path}"
        );
    }
}

#[cfg(unix)]
#[test]
fn refuses_a_link_in_place_of_canonical_scaffold_content() {
    let root = tempfile::tempdir().unwrap();
    scaffold(root.path());
    let source = root.path().join(".semctx/semantic/goals.sem");
    fs::remove_file(&source).unwrap();
    let target = root.path().join("elsewhere");
    fs::write(&target, "# outside the semantic tree\n").unwrap();
    std::os::unix::fs::symlink(target, source).unwrap();
    assert_eq!(
        observe_empty_model(root.path()),
        Err(SealError::UnsupportedEvidence)
    );
}
