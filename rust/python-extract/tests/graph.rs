use semctx_python_extract::{PythonGraphInput, ReferenceRequired, python_graph_facts};
use std::error::Error;

#[test]
fn replays_python_producer_facts() -> Result<(), Box<dyn Error>> {
    for (input, expected) in [
        (
            include_str!("fixtures/graph/python-graph-scope.stdin"),
            include_str!("fixtures/graph/python-graph-scope.stdout"),
        ),
        (
            include_str!("fixtures/graph/python-graph-import-order.stdin"),
            include_str!("fixtures/graph/python-graph-import-order.stdout"),
        ),
        (
            include_str!("fixtures/graph/python-graph-empty.stdin"),
            include_str!("fixtures/graph/python-graph-empty.stdout"),
        ),
    ] {
        let input: PythonGraphInput<'_> = serde_json::from_str(input)?;
        assert_eq!(
            python_graph_facts(&input)?,
            serde_json::from_str::<serde_json::Value>(expected)?
        );
    }
    Ok(())
}

#[test]
fn refuses_scope_and_marker_inputs_outside_the_native_slice() -> Result<(), Box<dyn Error>> {
    for (path, content, expected) in [
        ("./a.py", "def safe(): pass", ReferenceRequired::Path),
        (
            "a.py",
            "# @invariant limit: statement\ndef safe(): pass",
            ReferenceRequired::GraphMarker,
        ),
        ("a.py", "from other import *", ReferenceRequired::Import),
        ("a.py", "def broken(", ReferenceRequired::Syntax),
    ] {
        let input = serde_json::json!({
            "repositoryIdentity": "repo:example",
            "files": [{"relPath":path, "role":"source", "content":content}]
        })
        .to_string();
        let input: PythonGraphInput<'_> = serde_json::from_str(&input)?;
        assert_eq!(python_graph_facts(&input), Err(expected));
    }
    Ok(())
}

#[test]
fn refuses_distinct_import_relations_with_the_same_edge_id() -> Result<(), Box<dyn Error>> {
    let input: PythonGraphInput<'_> = serde_json::from_str(include_str!(
        "fixtures/graph/python-graph-import-collision.stdin"
    ))?;
    assert_eq!(
        python_graph_facts(&input),
        Err(ReferenceRequired::GraphImportCollision)
    );
    Ok(())
}
