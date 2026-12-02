use semctx_markdown_index::extract_document;
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    args: [String; 2],
    ok: String,
}

#[test]
fn replays_markdown_and_mdx_extraction() {
    for case in include_str!("fixtures/markdown.jsonl").lines() {
        let Case {
            args: [path, content],
            ok,
        } = serde_json::from_str(case).unwrap();
        assert_eq!(
            serde_json::to_string(&extract_document(&path, &content)).unwrap(),
            ok,
            "{path}"
        );
    }
}

#[test]
fn replays_markdown_facts_with_authored_references() {
    for case in include_str!("fixtures/facts.jsonl").lines() {
        let Case {
            args: [path, content],
            ok,
        } = serde_json::from_str(case).unwrap();
        let actual = semctx_markdown_index::document_facts(&path, &content, "repo:fixture", 1);
        let expected: Vec<serde_json::Value> = serde_json::from_str(&ok).unwrap();
        assert_eq!(actual, expected, "{path}");
    }
}

#[test]
fn decision_id_removes_a_separator_at_the_slug_limit() {
    let path = format!("docs/{}-tail.mdx", "x".repeat(54));
    let decision = format!("dec:docs-{}", "x".repeat(54));
    let facts = semctx_markdown_index::document_facts(
        &path,
        "---\ntype: adr\n---\n# Long ADR\n",
        "repo:fixture",
        1,
    );
    let decision_node = facts
        .iter()
        .find(|fact| fact["kind"] == "decision")
        .unwrap();
    let decides = facts.iter().find(|fact| fact["kind"] == "decides").unwrap();
    assert_eq!(decision_node["id"], decision);
    assert_eq!(decides["to"], decision);
}

#[test]
fn contradiction_keeps_the_authored_anchor_target() {
    let facts = semctx_markdown_index::document_facts(
        "docs/source.mdx",
        "---\ncontradicts: [docs/target.md, ./docs/target.md#balance]\n---\n# Source\n",
        "repo:fixture",
        1,
    );
    let contradictions: Vec<_> = facts
        .iter()
        .filter(|fact| fact["kind"] == "contradicts")
        .map(|fact| (&fact["to"], &fact["provenance"]))
        .collect();
    use serde_json::json;
    assert_eq!(
        contradictions,
        [
            (&json!("doc:docs/target.md"), &json!("authored")),
            (&json!("doc:docs/target.md#balance"), &json!("authored"))
        ]
    );
}
