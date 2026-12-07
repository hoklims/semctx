use std::{error::Error, path::Path};

pub(super) fn validate_flat_test_documents(
    dto: &serde_json::Value,
    root: &Path,
) -> Result<(), Box<dyn Error>> {
    use semctx_markdown_index::{extract_document, project_documents};
    use serde_json::Value;

    let discovered = dto["discovery"]["files"]
        .as_array()
        .ok_or("missing retained documents")?;
    let mut documents = Vec::new();
    for row in discovered.iter().filter(|row| row["role"] == "document") {
        let path = row["relPath"]
            .as_str()
            .ok_or("missing retained document path")?;
        let content = row["content"]
            .as_str()
            .ok_or("missing retained document bytes")?;
        let document = extract_document(path, content);
        if document.document_type != "doc"
            || document.bounded_context.is_some()
            || document.status.is_some()
            || document.deprecated
            || document.decision.is_some()
            || !document.capabilities.is_empty()
            || !document.invariants.is_empty()
            || !document.contradicts.is_empty()
        {
            return Err("unsupported TypeScript document semantics".into());
        }
        documents.push((path, content));
    }
    let expected = project_documents(
        root.to_str().ok_or("invalid retained document root")?,
        &documents,
    )?;
    let rows = &dto["rows"];
    let expected_nodes = expected["graph"]["nodes"]
        .as_array()
        .ok_or("missing projected documents")?;
    let document_nodes = expected_nodes
        .iter()
        .filter(|node| node["kind"] == "document")
        .collect::<Vec<_>>();
    let document_ids = document_nodes
        .iter()
        .map(|node| &node["id"])
        .collect::<Vec<_>>();
    let actual_nodes = rows["graph"]["nodes"]
        .as_array()
        .ok_or("missing TypeScript graph nodes")?
        .iter()
        .filter(|node| node["kind"] == "document")
        .collect::<Vec<_>>();
    let actual_edges = rows["graph"]["edges"]
        .as_array()
        .ok_or("missing TypeScript graph edges")?
        .iter()
        .filter(|edge| document_ids.contains(&&edge["from"]) || document_ids.contains(&&edge["to"]))
        .collect::<Vec<_>>();
    let actual_evidence = rows["evidence"]
        .as_array()
        .ok_or("missing TypeScript graph evidence")?
        .iter()
        .filter(|item| item["sourceKind"] == "document")
        .collect::<Vec<_>>();
    let same_rows = |mut actual: Vec<&Value>, mut expected: Vec<&Value>| {
        actual.sort_unstable_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        expected.sort_unstable_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        actual == expected
    };
    let expected_edges = expected["graph"]["edges"]
        .as_array()
        .ok_or("missing projected document edges")?;
    let expected_evidence = expected["evidence"]
        .as_array()
        .ok_or("missing projected document evidence")?;
    if !same_rows(actual_nodes, document_nodes)
        || !same_rows(actual_edges, expected_edges.iter().collect())
        || !same_rows(actual_evidence, expected_evidence.iter().collect())
    {
        return Err("TypeScript document facts differ from retained Markdown".into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn retained_markdown_facts_refuse_stale_headings_and_authored_claims() {
    let root = Path::new("/fixture");
    let body = "# Ordinary notes\n";
    let initial =
        semctx_markdown_index::project_documents("/fixture", &[("AGENTS.md", body)]).unwrap();
    let mut dto = serde_json::json!({
        "discovery": {"files":[{"relPath":"AGENTS.md","role":"document","content":body}]},
        "rows": initial,
    });
    validate_flat_test_documents(&dto, root).unwrap();
    let mut wrong_role = dto.clone();
    wrong_role["discovery"]["files"][0]["role"] = serde_json::json!("source");
    assert_eq!(
        validate_flat_test_documents(&wrong_role, root)
            .unwrap_err()
            .to_string(),
        "TypeScript document facts differ from retained Markdown"
    );

    dto["discovery"]["files"][0]["content"] = serde_json::json!("# Changed heading\n");
    assert_eq!(
        validate_flat_test_documents(&dto, root)
            .unwrap_err()
            .to_string(),
        "TypeScript document facts differ from retained Markdown"
    );
    for marker in [
        "type: adr\ndecision: Keep the old result",
        "invariants: [Keep the old result]",
    ] {
        dto["discovery"]["files"][0]["content"] =
            serde_json::json!(format!("---\n{marker}\n---\n{body}"));
        assert_eq!(
            validate_flat_test_documents(&dto, root)
                .unwrap_err()
                .to_string(),
            "unsupported TypeScript document semantics"
        );
    }
}
