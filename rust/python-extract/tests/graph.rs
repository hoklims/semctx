use semctx_python_extract::{
    PythonGraphFile, PythonGraphInput, PythonGraphRole, ReferenceRequired, python_graph_facts,
    python_ordinary_graph_facts,
};
use serde_json::{Value, json};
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

#[test]
fn ordinary_facts_keep_the_complete_import_tuples_for_projection() -> Result<(), Box<dyn Error>> {
    let input: PythonGraphInput<'_> = serde_json::from_str(include_str!(
        "fixtures/graph/python-graph-import-collision.stdin"
    ))?;
    let facts = python_ordinary_graph_facts(&input)?;
    let edges: Vec<_> = facts["factsByPath"]["source.py"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|fact| fact["kind"] == "imports")
        .collect();
    assert_eq!(edges.len(), 2);
    for (line, module) in [(1, "m_lvfrevwcupwd"), (2, "m_hxjmeaixwukp")] {
        assert!(
            edges.iter().any(|edge| edge["from"] == "mod:source.py"
                && edge["to"] == format!("mod:{module}.py")
                && edge["metadata"]["specifier"] == format!("{module}:{module}")
                && edge["evidence"][0]["startLine"] == line),
            "{edges:?}"
        );
    }
    Ok(())
}

fn file<'a>(name: &'a str, source: &'a str, role: PythonGraphRole) -> PythonGraphFile<'a> {
    PythonGraphFile {
        rel_path: name.into(),
        content: source.into(),
        role,
    }
}

fn graph(files: Vec<PythonGraphFile<'_>>) -> PythonGraphInput<'_> {
    PythonGraphInput {
        repository_identity: "repo:example".into(),
        files,
    }
}

#[test]
fn ordinary_markers_keep_symbol_evidence_and_typed_links() -> Result<(), Box<dyn Error>> {
    let source = concat!(
        "# @tag critical\n",
        "# @capability checkout\n",
        "# @boundedContext billing\n",
        "# @contract Receipts_v2: keep the identifier\n",
        "# @risk duplicate: bill only once\n",
        "# @invariant paid-once: apply at most once\n",
        "def transfer():\n    return 1\n",
    );
    let input = graph(vec![file("billing.py", source, PythonGraphRole::Source)]);
    assert_eq!(
        python_graph_facts(&input),
        Err(ReferenceRequired::GraphMarker)
    );
    let report = python_ordinary_graph_facts(&input)?;
    let facts = report["factsByPath"]["billing.py"].as_array().unwrap();
    assert_eq!(facts.len(), 14);
    let symbol = "sym:function:billing.py:transfer";
    let proof = json!([{"filePath":"billing.py","startLine":7,"endLine":8,"sourceKind":"code"}]);
    assert_eq!(
        facts[2],
        json!({
            "factType":"node","ordinal":2,"id":symbol,"kind":"function","name":"transfer",
            "filePath":"billing.py","boundedContext":"billing","evidence":proof,
            "tags":["critical"],"metadata":{}
        })
    );
    for (i, (kind, name, id, relation, statement)) in [
        (
            "capability",
            "checkout",
            "cap:checkout",
            "implements_capability",
            None,
        ),
        (
            "bounded_context",
            "billing",
            "bc:billing",
            "belongs_to",
            None,
        ),
        (
            "contract",
            "Receipts_v2",
            "contract:receipts-v2",
            "declares",
            Some("keep the identifier"),
        ),
        (
            "risk",
            "duplicate",
            "risk:duplicate",
            "related_to",
            Some("bill only once"),
        ),
        (
            "invariant",
            "paid-once",
            "inv:paid-once",
            "constrained_by",
            Some("apply at most once"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let ordinal = 4 + 2 * i;
        let tags = if kind == "bounded_context" {
            json!([])
        } else {
            json!(["from-code"])
        };
        let metadata = statement.map_or_else(|| json!({}), |s| json!({"statement":s}));
        assert_eq!(
            facts[ordinal],
            json!({
                "factType":"node","ordinal":ordinal,"id":id,"kind":kind,"name":name,
                "evidence":proof,"tags":tags,"metadata":metadata
            })
        );
        assert_eq!(
            facts[ordinal + 1],
            json!({
                "factType":"edge","ordinal":ordinal+1,"kind":relation,"from":symbol,
                "to":id,"evidence":proof,"metadata":{}
            })
        );
    }
    Ok(())
}

#[test]
fn ordinary_marker_ids_are_bounded_but_spelling_and_test_sites_are_preserved()
-> Result<(), Box<dyn Error>> {
    let prefix = "A".repeat(59);
    let raw = format!("{prefix}__Alias--");
    let source = format!(
        "class Checks:\r\n    # @tag safe @tag CRITICAL\r\n    # @boundedContext Bill_InG: ignored\r\n    # @boundedContext Other\r\n    # @Risk {raw}\r\n    @staticmethod\r\n    def check():\r\n        pass\r\n"
    );
    let input = graph(vec![file("test_bill.py", &source, PythonGraphRole::Test)]);
    let report = python_ordinary_graph_facts(&input)?;
    let facts = report["factsByPath"]["test_bill.py"].as_array().unwrap();
    let symbol = "sym:function:test_bill.py:Checks.check";
    let node = facts.iter().find(|f| f["id"] == symbol).unwrap();
    assert_eq!(node["boundedContext"], "Bill_InG");
    assert_eq!(node["tags"], json!(["CRITICAL", "safe"]));
    assert_eq!(node["metadata"]["scope"], "Checks");
    let proof = json!([{"filePath":"test_bill.py","startLine":7,"endLine":8,"sourceKind":"test"}]);
    for id in [
        "bc:bill-ing",
        "bc:other",
        &format!("risk:{}-", "a".repeat(59)),
    ] {
        let marker = facts.iter().find(|f| f["id"] == id).unwrap();
        assert_eq!(marker["evidence"], proof);
        assert_eq!(marker["metadata"], json!({}));
        let edge = facts
            .iter()
            .find(|f| f["from"] == symbol && f["to"] == id)
            .unwrap();
        assert_eq!(edge["evidence"], proof);
        if id.starts_with("risk:") {
            assert_eq!(marker["name"], raw);
            assert_eq!(marker["tags"], json!(["from-code"]));
        } else {
            assert_eq!(marker["tags"], json!([]));
        }
    }
    Ok(())
}

#[test]
fn ordinary_repeated_markers_preserve_each_site_and_degrade_conflicting_statements()
-> Result<(), Box<dyn Error>> {
    let definitions = concat!(
        "# @invariant limit: original\n# @capability limit: stable\ndef run(): pass\n",
        "# @invariant limit: original\n# @capability limit: stable\ndef run(): pass\n",
    );
    let other = "# @invariant limit: conflicting\ndef check(): pass\n";
    let a = || file("a.py", definitions, PythonGraphRole::Source);
    let b = || file("b.py", other, PythonGraphRole::Test);
    let report = python_ordinary_graph_facts(&graph(vec![a(), b()]))?;
    assert_eq!(report, python_ordinary_graph_facts(&graph(vec![b(), a()]))?);
    let rows = &report["factsByPath"];
    let all = |path: &str, id: &str| -> Vec<&Value> {
        rows[path]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["id"] == id)
            .collect()
    };
    let repeated = all("a.py", "cap:limit");
    assert_eq!(repeated.len(), 2);
    for marker in repeated {
        assert_eq!(marker["tags"], json!(["from-code"]));
        assert_eq!(marker["metadata"]["statement"], "stable");
    }
    let mut conflicting = all("a.py", "inv:limit");
    conflicting.extend(all("b.py", "inv:limit"));
    assert_eq!(conflicting.len(), 3);
    for (marker, (path, role, line, owner)) in conflicting.into_iter().zip([
        ("a.py", "code", 3, "sym:function:a.py:run#1"),
        ("a.py", "code", 6, "sym:function:a.py:run#2"),
        ("b.py", "test", 2, "sym:function:b.py:check"),
    ]) {
        let proof = json!([{"filePath":path,"startLine":line,"endLine":line,"sourceKind":role}]);
        assert_eq!(marker["evidence"], proof);
        assert_eq!(marker["tags"], json!(["from-code", "statement-divergent"]));
        assert_eq!(marker["metadata"], json!({}));
        assert!(
            rows[path]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["kind"] == "constrained_by"
                    && f["from"] == owner
                    && f["to"] == "inv:limit"
                    && f["evidence"] == proof)
        );
    }
    Ok(())
}
