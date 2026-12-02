#[path = "../src/init/gitignore.rs"]
mod gitignore;

#[test]
fn replays_gitignore_rewrites_from_the_legacy_initializer() {
    for case in include_str!("fixtures/init/gitignore-cases.jsonl").lines() {
        let case: serde_json::Value = serde_json::from_str(case).unwrap();
        let original = case["original"].as_str().unwrap();
        let (content, changed) = gitignore::compute_gitignore(original);
        assert_eq!(content, case["content"].as_str().unwrap(), "{original:?}");
        assert_eq!(changed, case["changed"].as_bool().unwrap(), "{original:?}");
    }
}
