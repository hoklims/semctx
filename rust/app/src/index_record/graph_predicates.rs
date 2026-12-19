#[cfg(all(unix, feature = "native-only"))]
use std::collections::BTreeSet;
use std::error::Error;
use std::path::Path;

use semctx_sql_index::PreparedIndex;
use serde_json::{Value, json};

use crate::index_v2_shared::{recording_input, verify_worktree};

#[cfg(all(unix, feature = "native-only"))]
pub(crate) fn two_decision_paths(capture: &Value) -> Option<[&str; 2]> {
    let [first, second] = capture["files"].as_array()?.as_slice() else {
        return None;
    };
    let names = [first["relPath"].as_str()?, second["relPath"].as_str()?];
    (names[0] != names[1]
        && names.iter().all(|path| {
            path.strip_suffix(".md").is_some_and(|stem| {
                !stem.is_empty()
                    && stem
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
        }))
    .then_some(names)
}

#[cfg(all(unix, feature = "native-only"))]
fn unique_ids(rows: &[Value]) -> bool {
    let mut ids = BTreeSet::new();
    rows.iter()
        .all(|row| row["id"].as_str().is_some_and(|id| ids.insert(id)))
}

#[cfg(all(unix, feature = "native-only"))]
pub(crate) fn two_decisions_matches(capture: &Value, prepared: &PreparedIndex) -> bool {
    let Some(paths) = two_decision_paths(capture) else {
        return false;
    };
    let rows = &prepared.rows;
    let (Some(nodes), Some(edges), Some(evidence), Some(claims)) = (
        rows["graph"]["nodes"].as_array(),
        rows["graph"]["edges"].as_array(),
        rows["evidence"].as_array(),
        rows["claims"].as_array(),
    ) else {
        return false;
    };
    let mut repositories = nodes.iter().filter(|node| node["kind"] == "repository");
    let Some(repository) = repositories.next() else {
        return false;
    };
    if repositories.next().is_some()
        || nodes.len() != 5
        || edges.len() != 4
        || claims.len() != 2
        || evidence.len() != 2
        || [nodes, edges, evidence, claims]
            .into_iter()
            .any(|rows| !unique_ids(rows))
        || rows["unresolvedReferences"] != json!([])
    {
        return false;
    }
    paths.into_iter().all(|path| {
        let find_node = |kind: &str| {
            nodes
                .iter()
                .find(|node| node["kind"] == kind && node["filePath"] == path)
        };
        let (Some(document), Some(decision)) = (find_node("document"), find_node("decision"))
        else {
            return false;
        };
        let source = json!({"filePath": path, "startLine": 1, "sourceKind": "document"});
        let sources = json!([source]);
        let Some(reference) = evidence.iter().find(|reference| {
            reference["filePath"] == path
                && reference["startLine"] == 1
                && reference["sourceKind"] == "document"
                && reference["id"].is_string()
        }) else {
            return false;
        };
        let statement = &decision["metadata"]["statement"];
        let has_edge = |kind: &str, from: &Value, to: &Value| {
            edges.iter().any(|edge| {
                edge["kind"] == kind
                    && &edge["from"] == from
                    && &edge["to"] == to
                    && edge["evidence"] == sources
            })
        };
        statement.as_str().is_some_and(|text| !text.is_empty())
            && document["evidence"] == sources
            && decision["evidence"] == sources
            && document["metadata"]["type"] == "adr"
            && has_edge("belongs_to", &document["id"], &repository["id"])
            && has_edge("decides", &document["id"], &decision["id"])
            && claims.iter().any(|claim| {
                claim["kind"] == "decision"
                    && claim["verificationStatus"] == "documented"
                    && &claim["statement"] == statement
                    && claim["subjectNodeIds"] == json!([decision["id"]])
                    && claim["evidenceIds"] == json!([reference["id"]])
            })
    })
}

pub(crate) fn two_decision_record_scope(capture: &Value, prepared: &PreparedIndex) -> bool {
    #[cfg(all(unix, feature = "native-only"))]
    return two_decisions_matches(capture, prepared);
    #[cfg(not(all(unix, feature = "native-only")))]
    let _ = (capture, prepared);
    #[cfg(not(all(unix, feature = "native-only")))]
    false
}

pub(crate) fn markdown_record_scope(capture: &Value, prepared: &PreparedIndex) -> bool {
    capture["files"].as_array().is_some_and(|files| {
        files.iter().all(|file| {
            file["relPath"]
                .as_str()
                .is_some_and(|path| path.ends_with(".md") || path.ends_with(".mdx"))
        })
    }) && (deprecation_graph(&prepared.rows) || first_annotation_graph(&prepared.rows))
        && prepared.rows["unresolvedReferences"] == json!([])
}

pub(crate) fn markdown_repeat_scope(capture: &Value, prepared: &PreparedIndex) -> bool {
    if !markdown_record_scope(capture, prepared) {
        return false;
    }
    resolved_contradiction_graph(&prepared.rows)
        || (deprecation_graph(&prepared.rows)
            && prepared.rows["claims"]
                .as_array()
                .is_some_and(|claims| claims.len() == 1)
            && capture["files"].as_array().is_some_and(|files| {
                matches!(files.as_slice(), [file]
                    if file["relPath"].as_str().is_some_and(|path| path.ends_with(".mdx")))
            }))
}

pub(crate) fn deprecation_claims(rows: &Value) -> bool {
    rows["claims"].as_array().is_some_and(|claims| {
        !claims.is_empty() && claims.iter().all(|claim| claim["kind"] == "deprecation")
    })
}

pub(crate) fn deprecation_graph(rows: &Value) -> bool {
    deprecation_claims(rows)
        && rows["graph"]["edges"]
            .as_array()
            .is_some_and(|edges| edges.iter().all(|edge| edge["kind"] == "belongs_to"))
}

pub(crate) fn first_annotation_graph(rows: &Value) -> bool {
    decision_graph(rows)
        || documented_invariant_graph(rows)
        || (cfg!(all(unix, feature = "native-only")) && resolved_contradiction_graph(rows))
}

pub(crate) fn resolved_contradiction_graph(rows: &Value) -> bool {
    let (Some(claims), Some(nodes), Some(edges)) = (
        rows["claims"].as_array(),
        rows["graph"]["nodes"].as_array(),
        rows["graph"]["edges"].as_array(),
    ) else {
        return false;
    };
    let [claim] = claims.as_slice() else {
        return false;
    };
    if claim["kind"] != "assumption"
        || claim["verificationStatus"] != "contradicted"
        || claim["tags"] != json!(["contradiction", "documentation"])
        || nodes.len() != 3
        || edges.len() != 3
    {
        return false;
    }
    let Some(repository) = nodes.iter().find(|node| node["kind"] == "repository") else {
        return false;
    };
    let Some(contradiction) = edges.iter().find(|edge| edge["kind"] == "contradicts") else {
        return false;
    };
    let from = &contradiction["from"];
    let to = &contradiction["to"];
    if from == to || claim["subjectNodeIds"] != json!([from, to]) {
        return false;
    }
    [from, to].iter().all(|id| {
        let Some(document) = nodes.iter().find(|node| {
            node["kind"] == "document"
                && node["id"] == **id
                && node["filePath"]
                    .as_str()
                    .is_some_and(|path| path.ends_with(".md"))
        }) else {
            return false;
        };
        edges.iter().any(|edge| {
            edge["kind"] == "belongs_to"
                && edge["from"] == document["id"]
                && edge["to"] == repository["id"]
                && edge["evidence"] == document["evidence"]
        }) && (**id != *from || contradiction["evidence"] == document["evidence"])
    })
}

pub(crate) fn documented_invariant_graph(rows: &Value) -> bool {
    let (Some(claims), Some(nodes), Some(edges)) = (
        rows["claims"].as_array(),
        rows["graph"]["nodes"].as_array(),
        rows["graph"]["edges"].as_array(),
    ) else {
        return false;
    };
    let [claim] = claims.as_slice() else {
        return false;
    };
    if claim["kind"] != "invariant" || claim["verificationStatus"] != "documented" {
        return false;
    }
    let mut invariants = nodes.iter().filter(|node| node["kind"] == "invariant");
    let Some(invariant) = invariants.next() else {
        return false;
    };
    if invariants.next().is_some()
        || invariant["tags"] != json!(["from-doc"])
        || claim["subjectNodeIds"] != json!([invariant["id"]])
        || !nodes.iter().all(|node| {
            matches!(
                node["kind"].as_str(),
                Some("repository" | "document" | "invariant")
            )
        })
    {
        return false;
    }
    let mut links = edges.iter().filter(|edge| edge["kind"] == "documents");
    let Some(link) = links.next() else {
        return false;
    };
    links.next().is_none()
        && link["to"] == invariant["id"]
        && nodes.iter().any(|doc| {
            doc["kind"] == "document"
                && doc["id"] == link["from"]
                && doc["evidence"].as_array().is_some_and(|sources| {
                    matches!(sources.as_slice(), [source]
                        if source["filePath"] == doc["filePath"] && source["sourceKind"] == "document")
                })
                && doc["evidence"] == invariant["evidence"]
                && doc["evidence"] == link["evidence"]
        })
        && edges.iter().all(|edge| match edge["kind"].as_str() {
            Some("documents") => true,
            Some("belongs_to") => {
                edge["from"]
                    .as_str()
                    .is_some_and(|from| from.starts_with("doc:"))
                    && edge["to"]
                        .as_str()
                        .is_some_and(|to| to.starts_with("repo:"))
            }
            _ => false,
        })
}

pub(crate) fn decision_graph(rows: &Value) -> bool {
    let (Some(claims), Some(nodes), Some(edges)) = (
        rows["claims"].as_array(),
        rows["graph"]["nodes"].as_array(),
        rows["graph"]["edges"].as_array(),
    ) else {
        return false;
    };
    let [claim] = claims.as_slice() else {
        return false;
    };
    let Some(subjects) = claim["subjectNodeIds"].as_array() else {
        return false;
    };
    let [subject] = subjects.as_slice() else {
        return false;
    };
    if claim["kind"] != "decision" || claim["verificationStatus"] != "documented" {
        return false;
    }
    let mut decision = nodes.iter().filter(|node| node["kind"] == "decision");
    let Some(node) = decision.next() else {
        return false;
    };
    decision.next().is_none()
        && &node["id"] == subject
        && nodes.iter().all(|node| {
            matches!(
                node["kind"].as_str(),
                Some("repository" | "document" | "decision")
            )
        })
        && edges
            .iter()
            .filter(|edge| edge["kind"] == "decides")
            .count()
            == 1
        && edges.iter().all(|edge| match edge["kind"].as_str() {
            Some("decides") => {
                &edge["to"] == subject
                    && nodes.iter().any(|doc| {
                        doc["kind"] == "document"
                            && doc["id"] == edge["from"]
                            && doc["filePath"] == node["filePath"]
                    })
            }
            Some("belongs_to") => {
                edge["from"]
                    .as_str()
                    .is_some_and(|from| from.starts_with("doc:"))
                    && edge["to"]
                        .as_str()
                        .is_some_and(|to| to.starts_with("repo:"))
            }
            _ => false,
        })
}

pub(crate) fn validate_markdown_record_baseline(
    root: &Path,
    git: &(Value, Vec<u8>),
    capture: &Value,
    prepared: &PreparedIndex,
    baseline: &[u8],
) -> Result<(), Box<dyn Error>> {
    if !git.1.is_empty() || !markdown_record_scope(capture, prepared) {
        return Err("unsupported Markdown relation baseline".into());
    }
    let report = verify_worktree(root, git, capture, &prepared.rows)?.report;
    let input = recording_input(
        &git.0,
        &git.0,
        &git.0,
        &report,
        prepared.seal["indexedAt"]
            .as_str()
            .ok_or("missing index time")?,
    );
    if semctx_verification_state_native::verification_state_bytes(&input)? != baseline {
        return Err("unsupported Markdown relation baseline".into());
    }
    Ok(())
}
