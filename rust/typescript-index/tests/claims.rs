use semctx_typescript_index::build_claims;
use serde_json::{Value, json};

fn node(id: &str, kind: &str, name: &str) -> Value {
    json!({"id": id, "kind": kind, "name": name, "tags": [], "metadata": {}, "evidence": []})
}

fn edge(id: &str, kind: &str, from: &str, to: &str) -> Value {
    json!({"id": id, "kind": kind, "from": from, "to": to, "metadata": {}, "evidence": []})
}

fn reference(source: &str, path: &str) -> Value {
    json!({"sourceKind": source, "filePath": path})
}

fn graph(nodes: Vec<Value>, edges: Vec<Value>) -> Value {
    json!({"nodes": nodes, "edges": edges})
}

fn find<'a>(claims: &'a [Value], kind: &str) -> &'a Value {
    claims
        .iter()
        .find(|claim| claim["kind"] == kind)
        .expect("claim kind")
}

#[test]
fn exported_interface_retains_identity_evidence_and_scoring() -> Result<(), String> {
    let graph = json!({
        "nodes": [{
            "id": "sym:interface:src/leaf.ts:Résumé", "kind": "interface", "name": "Résumé",
            "exported": true, "tags": [], "metadata": {},
            "evidence": [{"filePath": "./src\\leaf.ts", "startLine": 2, "endLine": 2, "sourceKind": "code"}],
        }],
        "edges": [],
    });
    assert_eq!(
        build_claims(&graph)?,
        vec![json!({
            "id": "claim:contract:exported-interface-resume-is-a-public-co-13eb6eeb",
            "kind": "contract",
            "statement": "Exported interface \"Résumé\" is a public, compiler-enforced contract.",
            "subjectNodeIds": ["sym:interface:src/leaf.ts:Résumé"],
            "evidenceIds": ["ev:code:src/leaf.ts:2:2"],
            "authority": 0.95, "freshness": 0.9, "confidence": 0.8116666666666666,
            "verificationStatus": "statically_verified", "tags": ["contract", "exported"],
        })]
    );
    Ok(())
}

#[test]
fn invariants_keep_status_precedence_and_authored_tags() -> Result<(), String> {
    for (tags, tested, expected) in [
        (vec![], false, "inferred"),
        (vec!["from-doc"], false, "documented"),
        (vec!["from-doc"], true, "tested"),
        (
            vec!["statement-divergent", "from-doc"],
            true,
            "contradicted",
        ),
    ] {
        let mut invariant = node("inv:kept", "invariant", "kept");
        invariant["tags"] = json!(tags);
        let mut source = node("sym:source", "function", "source");
        invariant["evidence"] = json!([reference("document", "docs/rules.md")]);
        source["evidence"] = json!([reference("code", "src/main.ts")]);
        let mut edges = vec![edge("edge:c", "constrained_by", "sym:source", "inv:kept")];
        if tested {
            edges.push(edge("edge:t", "tested_by", "sym:source", "test:missing"));
        }
        let claims = build_claims(&graph(vec![invariant, source], edges))?;
        let claim = find(&claims, "invariant");
        assert_eq!(claim["statement"], "Invariant: kept");
        assert_eq!(claim["verificationStatus"], expected);
        assert_eq!(claim["subjectNodeIds"], json!(["inv:kept", "sym:source"]));
        assert_eq!(
            claim["evidenceIds"],
            json!(["ev:document:docs/rules.md:0:0", "ev:code:src/main.ts:0:0"])
        );
        assert_eq!(
            claim["tags"],
            json!(std::iter::once("invariant").chain(tags).collect::<Vec<_>>())
        );
    }
    Ok(())
}

#[test]
fn capabilities_require_implementation_or_documentation_and_keep_status_precedence()
-> Result<(), String> {
    for (tags, implementers, tested, expected) in [
        (vec![], 0, false, None),
        (vec!["from-code"], 0, false, None),
        (vec!["from-doc"], 0, false, Some("inferred")),
        (vec![], 1, false, Some("inferred")),
        (vec!["from-code"], 1, false, Some("documented")),
        (vec!["from-code"], 1, true, Some("tested")),
        (vec!["statement-divergent"], 1, true, Some("contradicted")),
    ] {
        let mut capability = node("cap:pay", "capability", "pay");
        capability["tags"] = json!(tags);
        let mut edges = Vec::new();
        if implementers == 1 {
            edges.push(edge(
                "edge:i",
                "implements_capability",
                "sym:missing",
                "cap:pay",
            ));
        }
        if tested {
            edges.push(edge("edge:t", "tested_by", "sym:missing", "test:missing"));
        }
        let claims = build_claims(&graph(vec![capability], edges))?;
        if let Some(expected) = expected {
            let claim = find(&claims, "capability");
            assert_eq!(
                claim["statement"],
                format!("Capability \"pay\" is implemented by {implementers} symbol(s).")
            );
            assert_eq!(claim["verificationStatus"], expected);
            assert_eq!(claim["tags"], json!(["capability"]));
        } else {
            assert!(claims.is_empty());
        }
    }
    Ok(())
}

#[test]
fn explicit_contracts_keep_declarers_statements_and_divergence() -> Result<(), String> {
    let mut contract = node("contract:empty", "contract", "fallback");
    contract["metadata"] = json!({"statement": ""});
    let source = node("sym:source", "function", "source");
    let edges = vec![edge("edge:d", "declares", "sym:source", "contract:empty")];
    let claims = build_claims(&graph(
        vec![contract.clone(), source.clone()],
        edges.clone(),
    ))?;
    let claim = find(&claims, "contract");
    assert_eq!(claim["statement"], "");
    assert_eq!(
        claim["subjectNodeIds"],
        json!(["contract:empty", "sym:source"])
    );
    assert_eq!(claim["verificationStatus"], "statically_verified");
    contract["tags"] = json!(["statement-divergent"]);
    contract["metadata"] = json!({"statement": 3});
    let claims = build_claims(&graph(vec![contract, source], edges))?;
    let claim = find(&claims, "contract");
    assert_eq!(claim["statement"], "Contract: fallback");
    assert_eq!(claim["verificationStatus"], "contradicted");
    assert_eq!(claim["authority"], 0.15);
    assert_eq!(claim["freshness"], 0.1);
    Ok(())
}

#[test]
fn exported_types_require_explicit_true_and_use_exported_tags() -> Result<(), String> {
    let mut nodes = vec![
        node("type:no", "type", "no"),
        node("class:yes", "class", "yes"),
    ];
    nodes[1]["exported"] = json!(true);
    let mut exported = node("type:yes", "type", "yes");
    exported["exported"] = json!(true);
    exported["tags"] = json!(["statement-divergent"]);
    nodes.push(exported);
    let claims = build_claims(&graph(nodes, vec![]))?;
    assert_eq!(claims.len(), 1);
    assert_eq!(
        claims[0]["statement"],
        "Exported type \"yes\" is a public, compiler-enforced contract."
    );
    assert_eq!(claims[0]["verificationStatus"], "statically_verified");
    assert_eq!(claims[0]["tags"], json!(["contract", "exported"]));
    Ok(())
}

#[test]
fn behavior_hashes_original_edge_order_before_deduplicating_subjects() -> Result<(), String> {
    let mut test = node("test:t", "test", "ordered");
    test["evidence"] = json!([
        reference("test", "tests/main.ts"),
        reference("test", "./tests\\main.ts")
    ]);
    let mut a = node("sym:a", "function", "a");
    a["evidence"] = json!([reference("code", "src/a.ts")]);
    let mut b = node("sym:b", "function", "b");
    b["evidence"] = json!([reference("runtime", "src/b.ts")]);
    let claims = build_claims(&graph(
        vec![test, a, b],
        vec![
            edge("edge:z", "covers", "test:t", "sym:b"),
            edge("edge:a", "covers", "test:t", "sym:a"),
            edge("edge:m", "covers", "test:t", "sym:b"),
        ],
    ))?;
    let claim = find(&claims, "behavior");
    assert_eq!(
        claim["id"],
        "claim:behavior:behaviour-covered-by-test-ordered-e8f6313e"
    );
    assert_eq!(claim["subjectNodeIds"], json!(["test:t", "sym:b", "sym:a"]));
    assert_eq!(
        claim["evidenceIds"],
        json!([
            "ev:test:tests/main.ts:0:0",
            "ev:runtime:src/b.ts:0:0",
            "ev:code:src/a.ts:0:0"
        ])
    );
    assert_eq!(claim["confidence"], 0.8799999999999999);
    assert!(build_claims(&graph(vec![node("test:none", "test", "none")], vec![]))?.is_empty());
    Ok(())
}

#[test]
fn decisions_hash_utf16_and_keep_empty_or_non_ascii_statements() -> Result<(), String> {
    let mut decision = node("dec:😀", "decision", "fallback");
    decision["metadata"] = json!({"statement": "決定 😀"});
    let claims = build_claims(&graph(vec![decision.clone()], vec![]))?;
    assert_eq!(claims[0]["id"], "claim:decision:empty-63e11fbf");
    assert_eq!(claims[0]["authority"], 0.6);
    assert_eq!(claims[0]["freshness"], 0.7);
    decision["metadata"] = json!({"statement": ""});
    assert_eq!(
        build_claims(&graph(vec![decision.clone()], vec![]))?[0]["statement"],
        ""
    );
    decision["metadata"] = json!({"statement": false});
    assert_eq!(
        build_claims(&graph(vec![decision], vec![]))?[0]["statement"],
        "fallback"
    );
    Ok(())
}

#[test]
fn risks_collect_related_evidence_and_remain_inferred() -> Result<(), String> {
    let mut risk = node("risk:r", "risk", "release");
    risk["tags"] = json!(["statement-divergent"]);
    risk["metadata"] = json!({"statement": "Release risk"});
    let mut source = node("sym:s", "function", "source");
    source["evidence"] = json!([reference("manual", "release.txt")]);
    let claims = build_claims(&graph(
        vec![risk, source],
        vec![edge("edge:r", "related_to", "sym:s", "risk:r")],
    ))?;
    assert_eq!(claims[0]["statement"], "Release risk");
    assert_eq!(claims[0]["verificationStatus"], "inferred");
    assert_eq!(claims[0]["authority"], 0.4);
    assert_eq!(claims[0]["freshness"], 0.6);
    assert_eq!(
        claims[0]["evidenceIds"],
        json!(["ev:manual:release.txt:0:0"])
    );
    let fallback = build_claims(&graph(vec![node("risk:f", "risk", "fallback")], vec![]))?;
    assert_eq!(fallback[0]["statement"], "Risk: fallback");
    Ok(())
}

#[test]
fn documentation_keeps_deprecation_and_known_or_missing_contradictions() -> Result<(), String> {
    for (deprecated, tags) in [
        (json!({"deprecated": true}), json!([])),
        (json!({}), json!(["deprecated"])),
    ] {
        let mut doc = node("doc:old", "document", "Old guide");
        doc["metadata"] = deprecated;
        doc["tags"] = tags;
        doc["evidence"] = json!([reference("document", "docs/old.md")]);
        let target = node("doc:new", "document", "New guide");
        let mut contradiction = edge("edge:c", "contradicts", "doc:old", "doc:new");
        contradiction["evidence"] = json!([reference("git", "history.txt")]);
        let claims = build_claims(&graph(
            vec![doc, target],
            vec![
                contradiction,
                edge("edge:missing", "contradicts", "doc:old", "doc:missing"),
            ],
        ))?;
        let claim = find(&claims, "deprecation");
        assert_eq!(
            claim["statement"],
            "Deprecated documentation \"Old guide\" — its assertions are no longer authoritative."
        );
        assert_eq!(claim["authority"], 0.1);
        assert_eq!(claim["freshness"], 0.05);
        assert_eq!(claim["verificationStatus"], "deprecated");
        let known = claims
            .iter()
            .find(|claim| {
                claim["statement"] == "Documentation \"Old guide\" contradicts \"New guide\"."
            })
            .expect("known contradiction");
        assert_eq!(
            known["evidenceIds"],
            json!(["ev:document:docs/old.md:0:0", "ev:git:history.txt:0:0"])
        );
        assert_eq!(known["verificationStatus"], "contradicted");
        assert_eq!(known["subjectNodeIds"], json!(["doc:old", "doc:new"]));
        assert_eq!(known["tags"], json!(["contradiction", "documentation"]));
        assert!(claims.iter().any(|claim| claim["statement"]
            == "Documentation \"Old guide\" contradicts \"doc:missing\"."));
        assert!(claims.windows(2).all(|pair| {
            pair[0]["id"]
                .as_str()
                .expect("claim id")
                .encode_utf16()
                .cmp(pair[1]["id"].as_str().expect("claim id").encode_utf16())
                .is_le()
        }));
    }
    Ok(())
}

#[test]
fn rejects_malformed_graphs_and_evidence_without_panicking() {
    for invalid in [
        Value::Null,
        json!({}),
        json!({"nodes": [], "edges": {}}),
        graph(vec![json!({"id": "x"})], vec![]),
    ] {
        assert!(build_claims(&invalid).is_err(), "{invalid}");
    }
    for (field, invalid) in [
        ("id", json!("")),
        ("tags", json!([2])),
        ("metadata", json!([])),
        ("exported", json!("true")),
        ("evidence", json!(null)),
    ] {
        let mut invalid_node = node("inv:x", "invariant", "x");
        invalid_node[field] = invalid;
        assert!(
            build_claims(&graph(vec![invalid_node], vec![])).is_err(),
            "{field}"
        );
    }
    for invalid in [
        json!({}),
        json!({"sourceKind": "unknown", "filePath": "a.ts"}),
        json!({"sourceKind": "code", "filePath": 1}),
        json!({"sourceKind": "code", "filePath": "a.ts", "startLine": null}),
        json!({"sourceKind": "code", "filePath": "a.ts", "startLine": 0}),
        json!({"sourceKind": "code", "filePath": "a.ts", "startLine": 1.5}),
        json!({"sourceKind": "code", "filePath": "a.ts", "endLine": 9_007_199_254_740_992u64}),
    ] {
        let mut invalid_node = node("inv:x", "invariant", "x");
        invalid_node["evidence"] = json!([invalid]);
        assert!(build_claims(&graph(vec![invalid_node], vec![])).is_err());
    }
    let mut invalid_edge = edge("edge:x", "covers", "test:t", "sym:x");
    invalid_edge["from"] = json!("");
    assert!(build_claims(&graph(vec![], vec![invalid_edge])).is_err());
}
