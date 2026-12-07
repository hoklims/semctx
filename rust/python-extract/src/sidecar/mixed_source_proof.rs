use super::{Failure, SingleSourceWorkspace, ordered_ids, single_python_source_fragment, text};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub fn verify_single_mixed_python_source(
    config: &Value,
    path: &str,
    contents: &str,
    observation: &Value,
) -> Result<(), Failure> {
    if config["version"] != 2
        || config["selectionMode"] != "globs-v1"
        || config["languages"]["typescript"] != "on"
        || config["languages"]["python"] != "on"
        || !path.ends_with(".py")
    {
        return Err("unsupported TypeScript and Python composition input".into());
    }
    let file = select(&observation["discovery"], "files", |row| {
        row["language"] == "python" || python_path(&row["relPath"])
    })?;
    if file.len() != 1
        || file[0]["relPath"] != path
        || file[0]["language"] != "python"
        || file[0]["role"] != "source"
        || file[0]["content"] != contents
    {
        return Err("observed Python selection differs from the retained source".into());
    }
    let expected =
        single_python_source_fragment(config, path, contents, SingleSourceWorkspace::RootScope)?;
    let derived = &expected["sidecar"];
    let sidecar = &observation["snapshot"]["sidecar"];
    if sidecar["producerConfigurationDigest"] != derived["producerConfigurationDigest"] {
        return Err("mixed producer configuration differs from the retained config".into());
    }
    let ledger = &derived["discoveryLedger"][0];
    let producer = &ledger["selectedProducer"];
    for field in [
        "discoveryLedger",
        "factBatches",
        "capabilityProfiles",
        "producerResults",
    ] {
        let python = |row: &Value| {
            row["scope"]["language"] == "python"
                || row["producer"] == *producer
                || row["selectedProducer"] == *producer
        };
        if select(sidecar, field, python)? != select(derived, field, python)? {
            return Err(
                format!("observed Python {field} differs from independent extraction").into(),
            );
        }
    }

    let expected_rows = &expected["rows"];
    let graph = &expected_rows["graph"];
    let module = format!("mod:{path}");
    let expected_nodes = rows(graph, "nodes")?;
    let expected_edges = rows(graph, "edges")?;
    let expected_evidence = rows(expected_rows, "evidence")?;
    if expected_nodes.len() != 2
        || expected_edges.len() != 2
        || expected_evidence.len() != 2
        || expected_rows["claims"] != json!([])
        || !expected_nodes
            .iter()
            .any(|row| row["id"] == module && row["kind"] == "module")
        || !expected_nodes.iter().any(|row| row["kind"] == "function")
    {
        return Err("unsupported graph shape for one mixed Python source".into());
    }

    let observed_rows = &observation["rows"];
    let observed_graph = &observed_rows["graph"];
    let all_nodes = rows(observed_graph, "nodes")?;
    let all_edges = rows(observed_graph, "edges")?;
    let evidence = rows(observed_rows, "evidence")?;
    let all_node_ids = unique_ids(all_nodes)?;
    unique_ids(all_edges)?;
    let all_evidence_ids = unique_ids(evidence)?;
    let python_node_ids = unique_ids(expected_nodes)?;
    let python_evidence_ids = unique_ids(expected_evidence)?;
    let uses_python_node =
        |node: &Value| node.as_str().is_some_and(|id| python_node_ids.contains(id));
    let uses_python_evidence = |row: &Value| python_path(&row["filePath"]);
    let uses_nested_python_evidence = |row: &Value| {
        row["evidence"]
            .as_array()
            .is_some_and(|refs| refs.iter().any(uses_python_evidence))
    };
    let observed_nodes = select(observed_graph, "nodes", |row| {
        uses_python_evidence(row)
            || uses_python_node(&row["id"])
            || uses_nested_python_evidence(row)
    })?;
    let observed_edges = select(observed_graph, "edges", |row| {
        uses_python_node(&row["from"])
            || uses_python_node(&row["to"])
            || uses_nested_python_evidence(row)
    })?;
    let observed_evidence = select(observed_rows, "evidence", uses_python_evidence)?;
    if observed_nodes != *expected_nodes
        || observed_edges != *expected_edges
        || observed_evidence != *expected_evidence
        || all_edges.iter().any(|row| {
            !["from", "to"].iter().all(|field| {
                row[*field]
                    .as_str()
                    .is_some_and(|id| all_node_ids.contains(id))
            })
        })
    {
        return Err("observed Python graph rows differ from independent extraction".into());
    }
    for claim in rows(observed_rows, "claims")? {
        for (field, all_ids, python_ids) in [
            ("subjectNodeIds", &all_node_ids, &python_node_ids),
            ("evidenceIds", &all_evidence_ids, &python_evidence_ids),
        ] {
            for reference in rows(claim, field)? {
                let id = reference
                    .as_str()
                    .filter(|id| all_ids.contains(id))
                    .ok_or("unresolved claim reference in the mixed graph")?;
                if python_ids.contains(id) {
                    return Err("unsupported Python-backed claim in the mixed graph".into());
                }
            }
        }
    }
    Ok(())
}

fn python_path(path: &Value) -> bool {
    path.as_str().is_some_and(|path| path.ends_with(".py"))
}

fn unique_ids(rows: &[Value]) -> Result<BTreeSet<&str>, Failure> {
    let ids = rows
        .iter()
        .map(|row| text(row, "id"))
        .collect::<Result<BTreeSet<_>, _>>()?;
    if ids.len() != rows.len() {
        return Err("duplicate identity in the mixed graph".into());
    }
    Ok(ids)
}

fn rows<'a>(parent: &'a Value, field: &str) -> Result<&'a Vec<Value>, Failure> {
    parent[field]
        .as_array()
        .ok_or_else(|| format!("missing mixed observation {field}").into())
}

fn select(
    parent: &Value,
    field: &str,
    keep: impl Fn(&Value) -> bool,
) -> Result<Vec<Value>, Failure> {
    let mut output: Vec<_> = rows(parent, field)?
        .iter()
        .filter(|row| keep(row))
        .cloned()
        .collect();
    if matches!(field, "nodes" | "edges" | "evidence") {
        ordered_ids(&mut output);
    }
    Ok(output)
}
