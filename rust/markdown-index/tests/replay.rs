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
