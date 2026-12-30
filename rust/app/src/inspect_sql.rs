use crate::index_v2_shared::{color_enabled, paint};
use semctx_cli_args::parse_args;
use semctx_index_snapshot::{
    ReadinessError, decode_repository_facts, read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;

const INSPECT_KINDS: &[&str] = &[
    "symbol",
    "capability",
    "invariant",
    "contract",
    "test",
    "document",
    "any",
];

pub(crate) fn is_known_kind(kind: &str) -> bool {
    INSPECT_KINDS.contains(&kind)
}

pub(crate) fn run(args: &[OsString]) -> Option<String> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["inspect", kind, query] = args.positionals() else {
        return None;
    };
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "json" | "root"))
    {
        return None;
    }
    let root = Path::new(if args.flags().iter().any(|(key, _)| *key == "root") {
        args.flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))?
    } else {
        "."
    });
    let unknown_kind = !is_known_kind(kind);
    let effective_kind = if unknown_kind { "any" } else { kind };
    let report = inspect_with_readiness(root, effective_kind, query).ok()??;
    let color = color_enabled();
    let rendered = if args.flag_bool("json") {
        serde_json::to_string_pretty(&report).ok()?
    } else {
        render_text(&report, color)?
    };
    if unknown_kind {
        eprintln!(
            "{} unknown inspect kind \"{kind}\", searching all kinds",
            paint("WARN", 33, color)
        );
    }
    Some(rendered)
}

pub(crate) fn render_text(report: &Value, color: bool) -> Option<String> {
    let style = |text: &str, value| paint(text, value, color);
    let title = format!(
        "Inspect \"{}\" (kind={})",
        report["query"].as_str()?,
        report["kind"].as_str()?
    );
    let mut output = format!("\n{}\n\n{}", style(&title, 1), style("Matched nodes", 1));
    let nodes = report["matchedNodes"].as_array()?;
    if nodes.is_empty() {
        write!(output, "\n{}", style("  no matches", 2)).ok()?;
    }
    for node in nodes {
        let kind = style(node["kind"].as_str()?, 36);
        let name = node["name"].as_str()?;
        let path = style(
            node["filePath"].as_str().or_else(|| node["id"].as_str())?,
            2,
        );
        write!(output, "\n  {kind} {name} {path}").ok()?;
    }
    write!(output, "\n\n{}", style("Related claims (by authority)", 1)).ok()?;
    let claims = report["relatedClaims"].as_array()?;
    for claim in claims {
        write!(
            output,
            "\n  ({}/{}) {}",
            claim["kind"].as_str()?,
            claim["verificationStatus"].as_str()?,
            claim["statement"].as_str()?
        )
        .ok()?;
    }
    if claims.is_empty() {
        write!(output, "\n{}", style("  none", 2)).ok()?;
    }
    write!(output, "\n\n{}", style("Relations", 1)).ok()?;
    let relations = report["relations"].as_array()?;
    for relation in relations.iter().take(40) {
        let arrow = format!("--{}-->", relation["kind"].as_str()?);
        write!(
            output,
            "\n  {} {} {}",
            relation["fromName"].as_str()?,
            style(&arrow, 2),
            relation["toName"].as_str()?
        )
        .ok()?;
    }
    if relations.len() > 40 {
        write!(
            output,
            "\n{}",
            style(&format!("  ... and {} more", relations.len() - 40), 2)
        )
        .ok()?;
    }
    let contradictions = report["contradictions"].as_array()?;
    if !contradictions.is_empty() {
        write!(
            output,
            "\n\n{}",
            style("Contradictory / deprecated sources (non-normative)", 1)
        )
        .ok()?;
        for claim in contradictions {
            write!(
                output,
                "\n  {} {}",
                style("~", 33),
                claim["statement"].as_str()?
            )
            .ok()?;
        }
    }
    write!(output, "\n\n{}", style("Files to read", 1)).ok()?;
    let files = report["filesToRead"].as_array()?;
    for file in files {
        write!(output, "\n  {}", style(file.as_str()?, 32)).ok()?;
    }
    if files.is_empty() {
        write!(output, "\n{}", style("  none", 2)).ok()?;
    }
    Some(output)
}

pub(crate) fn inspect_with_readiness(
    root: &Path,
    kind: &str,
    query: &str,
) -> Result<Option<Value>, ReadinessError> {
    if !is_known_kind(kind) {
        return Ok(None);
    }
    let snapshot = read_checkpointed_index_health_snapshot(root)?;
    let Ok(rows) = decode_repository_facts(snapshot) else {
        return Ok(None);
    };
    Ok(inspect_rows(rows, kind, query))
}

fn inspect_rows(rows: Value, kind: &str, query: &str) -> Option<Value> {
    let nodes = rows["graph"]["nodes"].as_array()?;
    let edges = rows["graph"]["edges"].as_array()?;
    let claims = rows["claims"].as_array()?;
    let evidence = rows["evidence"].as_array()?;
    let needle = query.to_lowercase();
    let mut matched_nodes = nodes
        .iter()
        .filter(|node| {
            matches_kind(kind, node["kind"].as_str().unwrap_or_default())
                && ["name", "id"].into_iter().any(|key| {
                    node[key]
                        .as_str()
                        .is_some_and(|value| value.to_lowercase().contains(&needle))
                })
        })
        .collect::<Vec<_>>();
    matched_nodes.sort_by(|left, right| compare_ids(left, right));
    let matched_ids = matched_nodes
        .iter()
        .filter_map(|node| node["id"].as_str())
        .collect::<BTreeSet<_>>();
    let names = nodes
        .iter()
        .map(|node| Some((node["id"].as_str()?, node["name"].as_str()?)))
        .collect::<Option<BTreeMap<_, _>>>()?;
    let mut related_claims = claims
        .iter()
        .filter(|claim| {
            claim["subjectNodeIds"].as_array().is_some_and(|ids| {
                ids.iter()
                    .any(|id| id.as_str().is_some_and(|id| matched_ids.contains(id)))
            })
        })
        .map(|claim| (claim["authority"].as_f64().unwrap_or_default(), claim))
        .collect::<Vec<_>>();
    related_claims.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| compare_ids(left.1, right.1))
    });
    let related_claims = related_claims
        .into_iter()
        .map(|(_, claim)| claim)
        .collect::<Vec<_>>();

    let mut relations = Vec::new();
    for edge in edges {
        let from = edge["from"].as_str()?;
        let to = edge["to"].as_str()?;
        if matched_ids.contains(from) || matched_ids.contains(to) {
            relations.push(json!({
                "from": from, "fromName": names.get(from).copied().unwrap_or(from),
                "kind": edge["kind"], "to": to, "toName": names.get(to).copied().unwrap_or(to),
            }));
        }
    }

    let contradictions: Vec<_> = related_claims
        .iter()
        .filter(|claim| {
            matches!(
                claim["verificationStatus"].as_str(),
                Some("deprecated" | "contradicted")
            )
        })
        .copied()
        .collect();
    let mut referenced = BTreeSet::new();
    for claim in &related_claims {
        for id in claim["evidenceIds"].as_array()? {
            referenced.insert(id.as_str()?.to_owned());
        }
    }
    for node in &matched_nodes {
        for reference in node["evidence"].as_array()? {
            referenced.insert(evidence_id(reference)?);
        }
    }
    let mut evidence = evidence
        .iter()
        .filter(|record| {
            record["id"]
                .as_str()
                .is_some_and(|id| referenced.contains(id))
        })
        .collect::<Vec<_>>();
    evidence.sort_by(|left, right| compare_ids(left, right));
    let mut files = matched_nodes
        .iter()
        .filter_map(|node| node["filePath"].as_str())
        .collect::<Vec<_>>();
    files.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    files.dedup();
    Some(json!({
        "query": query, "kind": kind, "matchedNodes": matched_nodes, "relatedClaims": related_claims,
        "relations": relations, "contradictions": contradictions, "evidence": evidence, "filesToRead": files,
    }))
}

fn matches_kind(kind: &str, node_kind: &str) -> bool {
    match kind {
        "any" => true,
        "symbol" => matches!(
            node_kind,
            "symbol" | "function" | "class" | "interface" | "type" | "enum"
        ),
        _ => kind == node_kind,
    }
}

fn evidence_id(reference: &Value) -> Option<String> {
    let path = reference["filePath"].as_str()?.replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    let kind = reference["sourceKind"].as_str()?;
    let start = reference["startLine"].as_u64().unwrap_or(0);
    let end = reference["endLine"].as_u64().unwrap_or(0);
    Some(format!("ev:{kind}:{path}:{start}:{end}"))
}

fn compare_ids(left: &Value, right: &Value) -> std::cmp::Ordering {
    left["id"]
        .as_str()
        .unwrap_or_default()
        .encode_utf16()
        .cmp(right["id"].as_str().unwrap_or_default().encode_utf16())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_rows_sorts_deterministically_and_resolves_adr0038_relations_and_evidence() {
        let rows = json!({
            "graph": {
                "nodes": [
                    {
                        "id": "sym:symbol:src/lib.rs:Engine.run",
                        "kind": "symbol",
                        "name": "impl Engine::run",
                        "filePath": "src/lib.rs",
                        "evidence": [{"filePath": "src/lib.rs", "sourceKind": "code", "startLine": 2, "endLine": 4}],
                        "tags": [],
                        "metadata": {}
                    },
                    {
                        "id": "cap:exec",
                        "kind": "capability",
                        "name": "exec",
                        "evidence": [],
                        "tags": [],
                        "metadata": {}
                    }
                ],
                "edges": [
                    {
                        "id": "edge:1",
                        "kind": "implements_capability",
                        "from": "sym:symbol:src/lib.rs:Engine.run",
                        "to": "cap:exec",
                        "evidence": [],
                        "metadata": {}
                    }
                ]
            },
            "claims": [
                {
                    "id": "claim:b",
                    "kind": "risk",
                    "statement": "second",
                    "subjectNodeIds": ["sym:symbol:src/lib.rs:Engine.run"],
                    "evidenceIds": [],
                    "authority": 0.9,
                    "freshness": 1.0,
                    "confidence": 1.0,
                    "verificationStatus": "contradicted",
                    "tags": []
                },
                {
                    "id": "claim:a",
                    "kind": "decision",
                    "statement": "first",
                    "subjectNodeIds": ["sym:symbol:src/lib.rs:Engine.run"],
                    "evidenceIds": ["ev:document:docs/a.md:1:1"],
                    "authority": 0.9,
                    "freshness": 1.0,
                    "confidence": 1.0,
                    "verificationStatus": "documented",
                    "tags": []
                }
            ],
            "evidence": [
                {"id": "ev:document:docs/a.md:1:1", "filePath": "docs/a.md", "startLine": 1, "endLine": 1, "sourceKind": "document"},
                {"id": "ev:code:src/lib.rs:2:4", "filePath": "src/lib.rs", "startLine": 2, "endLine": 4, "sourceKind": "code"}
            ]
        });
        let report = inspect_rows(rows, "symbol", "Engine.run").unwrap();
        assert_eq!(report["matchedNodes"].as_array().unwrap().len(), 1);
        assert_eq!(report["relatedClaims"][0]["id"], "claim:a");
        assert_eq!(report["relatedClaims"][1]["id"], "claim:b");
        assert_eq!(report["contradictions"][0]["id"], "claim:b");
        assert_eq!(report["relations"][0]["fromName"], "impl Engine::run");
        assert_eq!(report["relations"][0]["toName"], "exec");
        assert_eq!(report["evidence"][0]["id"], "ev:code:src/lib.rs:2:4");
        assert_eq!(report["evidence"][1]["id"], "ev:document:docs/a.md:1:1");
        assert_eq!(report["filesToRead"], json!(["src/lib.rs"]));
    }
}
