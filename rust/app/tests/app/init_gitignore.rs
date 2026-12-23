#[path = "../../src/init/gitignore.rs"]
mod gitignore;

#[test]
fn replays_gitignore_rewrites_from_the_legacy_initializer() {
    for case in include_str!("../fixtures/init/gitignore-cases.jsonl").lines() {
        let case: serde_json::Value = serde_json::from_str(case).unwrap();
        let original = case["original"].as_str().unwrap();
        let (content, changed) = gitignore::compute_gitignore(original);
        assert_eq!(content, case["content"].as_str().unwrap(), "{original:?}");
        assert_eq!(changed, case["changed"].as_bool().unwrap(), "{original:?}");
    }
}

#[test]
fn preserves_deliberate_ignore_all_semctx_rules_when_requested() {
    for original in [
        ".semctx/\n",
        "node_modules/\n.semctx/\ndist/\n",
        "node_modules/\r\n.semctx\r\n",
    ] {
        assert!(gitignore::has_ignore_all_semctx(original), "{original:?}");
        let (content, changed) = gitignore::compute_gitignore_preserving_ignore_all(original);
        assert_eq!(content, original);
        assert!(!changed);
    }

    for original in [
        "",
        "node_modules/\n",
        "# .semctx/\nnode_modules/\n",
        ".semctx/\n!.semctx/config.json\n",
    ] {
        assert!(!gitignore::has_ignore_all_semctx(original), "{original:?}");
        let (content, changed) = gitignore::compute_gitignore_preserving_ignore_all(original);
        assert_eq!((content, changed), gitignore::compute_gitignore(original));
    }
}
