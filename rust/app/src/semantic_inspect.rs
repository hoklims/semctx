use std::path::Path;

use semctx_index_snapshot::{
    ReadinessError, decode_repository_facts, read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};

use crate::semantic_check::compare_semantic_text;
use crate::semantic_slice::{Model, ObservedModel, string, strings, values};

const CHANGE_REF_FIELDS: [(&str, &str); 4] = [
    ("serves", "serves"),
    ("preserves", "preserves"),
    ("requiresEvidence", "requires_evidence"),
    ("openUnknowns", "unknown"),
];

pub(crate) fn mcp_report(root: &Path, id: &str) -> Option<Value> {
    match inspect_at(root, id) {
        Ok(report) => report,
        Err(ReadinessError::ConfigNotFound) => Some(json!({"readinessError":"CONFIG_NOT_FOUND"})),
        Err(ReadinessError::RepoNotIndexed) => Some(json!({"readinessError":"REPO_NOT_INDEXED"})),
        Err(ReadinessError::ConfigInvalid) => Some(json!({"readinessError":"CONFIG_INVALID"})),
        Err(_) => None,
    }
}

fn inspect_at(root: &Path, id: &str) -> Result<Option<Value>, ReadinessError> {
    let observed = match ObservedModel::read(root) {
        Ok(model) => model,
        Err(error) => return Ok(error.report()),
    };
    let snapshot = match read_checkpointed_index_health_snapshot(root) {
        Ok(snapshot) => snapshot,
        Err(error) if observed.still_matches(root) => return Err(error),
        Err(_) => return Ok(None),
    };
    let Ok(facts) = decode_repository_facts(snapshot) else {
        return Ok(None);
    };
    let report = inspect(&observed.model, id, &facts);
    Ok(observed.still_matches(root).then_some(report))
}

fn inspect(model: &Model, id: &str, facts: &Value) -> Value {
    let node = model.nodes.get(id);
    let change = model.changes.get(id);
    let mut incoming = Vec::new();
    for node in model.nodes.values() {
        for relation in values(node, "relations").filter(|relation| relation["to"] == id) {
            incoming.push((string(node, "id"), string(relation, "kind")));
        }
    }
    for change in model.changes.values() {
        for (field, kind) in CHANGE_REF_FIELDS {
            if strings(change, field).any(|to| to == id) {
                incoming.push((string(change, "id"), kind));
            }
        }
    }
    incoming.sort_by(|(from_a, kind_a), (from_b, kind_b)| {
        compare_semantic_text(from_a, from_b).then_with(|| compare_semantic_text(kind_a, kind_b))
    });
    let mut links: Vec<_> = node
        .into_iter()
        .chain(change)
        .flat_map(|owner| values(owner, "repositoryLinks"))
        .collect();
    links.sort_by(|a, b| {
        compare_semantic_text(string(a, "kind"), string(b, "kind"))
            .then_with(|| compare_semantic_text(string(a, "ref"), string(b, "ref")))
    });
    let mut report = json!({"id":id,"found":node.or(change).is_some()});
    if let Some(node) = node {
        report["node"] = node.clone();
    }
    if let Some(change) = change {
        report["change"] = change.clone();
    }
    report["incoming"] = json!(
        incoming
            .into_iter()
            .map(|(from, field)| json!({"from":from,"field":field}))
            .collect::<Vec<_>>()
    );
    report["linkResolutions"] = json!(resolve_links(id, &links, facts));
    report
}

#[cfg(all(feature = "native-only", any(unix, windows)))]
fn resolve_links(id: &str, links: &[&Value], facts: &Value) -> Vec<Value> {
    let index = crate::semantic_check::general::RepositoryLinkIndex::new(facts);
    links
        .iter()
        .map(|link| {
            let resolved = index.resolve(link);
            if resolved["resolved"] == true {
                let mut item = json!({"ownerId":id,"link":link,"resolved":true});
                if resolved["legacy"] == true {
                    item["legacy"] = json!(true);
                }
                item
            } else {
                let mut item = json!({
                    "ownerId": id,
                    "link": link,
                    "resolved": false,
                    "reason": resolved["reason"],
                    "reasonCode": resolved["reasonCode"],
                });
                if let Some(candidates) = resolved.get("candidates") {
                    item["candidates"] = candidates.clone();
                }
                item
            }
        })
        .collect()
}

#[cfg(not(all(feature = "native-only", any(unix, windows))))]
fn resolve_links(id: &str, links: &[&Value], facts: &Value) -> Vec<Value> {
    links
        .iter()
        .map(|link| resolve(id, link, facts))
        .collect()
}

#[cfg(not(all(feature = "native-only", any(unix, windows))))]
fn resolve(id: &str, link: &Value, facts: &Value) -> Value {
    let kind = string(link, "kind");
    let reference = string(link, "ref");
    let nodes = &facts["graph"];
    let missing = match kind {
        "file" if !values(nodes, "nodes").any(|node| node["filePath"] == reference) => Some((
            "path_absent",
            "no indexed file matches this path".to_owned(),
        )),
        "file" => None,
        "claim" if !values(facts, "claims").any(|claim| claim["id"] == reference) => {
            Some(("claim_absent", "claim id not found in the graph".to_owned()))
        }
        "claim" => None,
        "evidence" if !values(facts, "evidence").any(|evidence| evidence["id"] == reference) => {
            Some((
                "evidence_absent",
                "evidence id not found in the graph".to_owned(),
            ))
        }
        "evidence" => None,
        "symbol" => Some(symbol_refusal(reference)),
        _ if !values(nodes, "nodes").any(|node| node["id"] == reference) => Some((
            "node_absent",
            format!("{kind} node id not found in the graph"),
        )),
        _ => None,
    };
    match missing {
        Some((code, reason)) => {
            json!({"ownerId":id,"link":link,"resolved":false,"reason":reason,"reasonCode":code})
        }
        None => json!({"ownerId":id,"link":link,"resolved":true}),
    }
}

#[cfg(not(all(feature = "native-only", any(unix, windows))))]
fn symbol_refusal(reference: &str) -> (&'static str, String) {
    let parts: Vec<_> = reference.split(':').take(6).collect();
    if let ["sym", kind, path, name, line] = parts.as_slice()
        && !kind.is_empty()
        && !path.is_empty()
        && !name.is_empty()
        && ascii_digits(line)
    {
        return (
            "symbol_gone",
            "deprecated line-bearing anchor names a symbol this repository no longer contains"
                .to_owned(),
        );
    }
    if let ["sym", kind, path, qualified] = parts.as_slice()
        && !kind.is_empty()
        && !path.is_empty()
        && let Some(last) = qualified.rsplit('.').next()
        && let Some((name, ordinal)) = last.rsplit_once('#')
        && !name.is_empty()
        && !name.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        && ascii_digits(ordinal)
    {
        return (
            "ambiguous",
            "a '#N' collision discriminator follows source order and is not an anchorable address"
                .to_owned(),
        );
    }
    (
        "symbol_gone",
        "symbol node id not found in the graph".to_owned(),
    )
}

#[cfg(not(all(feature = "native-only", any(unix, windows))))]
fn ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) mod cli {
    use super::*;
    use crate::index_v2_shared::{color_enabled, paint};
    use semctx_cli_args::parse_args;
    use std::ffi::OsString;
    use std::fmt::Write as _;

    pub(crate) struct CliResult {
        pub stdout: Option<String>,
        pub stderr: Option<String>,
        pub exit_code: i32,
    }

    pub(crate) fn run(args: &[OsString]) -> Option<CliResult> {
        let utf8 = args
            .iter()
            .map(|arg| arg.to_str())
            .collect::<Option<Vec<_>>>()?;
        let parsed = parse_args(&utf8);
        let ["semantic", "inspect", id] = parsed.positionals() else {
            return None;
        };
        if !parsed.duplicate_flags().is_empty()
            || parsed
                .flags()
                .iter()
                .any(|(name, _)| !matches!(*name, "json" | "root"))
        {
            return None;
        }
        let root = Path::new(if parsed.flags().iter().any(|(name, _)| *name == "root") {
            parsed
                .flag_string("root")
                .filter(|root| !root.is_empty() && !root.starts_with('-'))?
        } else {
            "."
        });
        let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
        let root = anchor.root_path();
        if !ordinary_git_root(root) || !absent_database(root) {
            return None;
        }
        let workspace = root.join(".semctx");
        let config = crate::cli_readiness_refusal::read_config(&workspace).ok()?;
        let semctx_config_projection::ConfigProjection::Parsed(projected) =
            semctx_config_projection::project_config(&config)
        else {
            return None;
        };
        if projected.version() != semctx_config_projection::ConfigVersion::V1 {
            return None;
        }
        let observed = ObservedModel::read(root).ok()?;
        let mut report = inspect(&observed.model, id, &Value::Null);
        report["linkResolutions"] = json!([]);
        let output = render_cli(&report, id, parsed.flag_bool("json"));
        let publication = anchor.publish_pristine_if(|| {
            if !absent_database(root)
                || crate::cli_readiness_refusal::read_config(&workspace)? != config
                || !observed.still_matches(root)
            {
                return Err("semantic inputs changed before database publication".into());
            }
            Ok(())
        });
        if publication.is_err() {
            return Some(CliResult {
                stdout: None,
                stderr: Some(format!(
                    "{} [STORE_ERROR] Repository state is unavailable",
                    paint("ERROR", 31, color_enabled())
                )),
                exit_code: 1,
            });
        }
        Some(output)
    }

    fn absent_database(root: &Path) -> bool {
        use semctx_index_snapshot::checkpointed_database_path;
        use std::io::ErrorKind;

        matches!(
            checkpointed_database_path(root),
            Err(ReadinessError::RepoNotIndexed)
        ) && [
            "semctx.db",
            "semctx.db-wal",
            "semctx.db-shm",
            "semctx.db-journal",
        ]
        .into_iter()
        .all(|entry| {
            matches!(root.join(".semctx").join(entry).symlink_metadata(),
                Err(error) if error.kind() == ErrorKind::NotFound)
        })
    }

    fn ordinary_git_root(root: &Path) -> bool {
        root.join(".git")
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir())
            && semctx_git_observation::git_output(
                root,
                &["--no-optional-locks", "rev-parse", "--show-prefix"],
                1024,
            )
            .is_ok_and(|output| {
                output.status.success()
                    && output.stderr.is_empty()
                    && matches!(output.stdout.as_slice(), b"\n" | b"\r\n")
            })
    }

    fn render_cli(report: &Value, id: &str, json: bool) -> CliResult {
        let found = report["found"] == true;
        if json {
            return CliResult {
                stdout: serde_json::to_string_pretty(&report).ok(),
                stderr: None,
                exit_code: i32::from(!found),
            };
        };
        let color = color_enabled();
        if found {
            CliResult {
                stdout: Some(render_text(report, color)),
                stderr: None,
                exit_code: 0,
            }
        } else {
            CliResult {
                stdout: None,
                stderr: Some(format!(
                    "{} no semantic node or change with id \"{id}\"",
                    paint("ERROR", 31, color)
                )),
                exit_code: 1,
            }
        }
    }

    fn render_text(report: &Value, color: bool) -> String {
        let id = string(report, "id");
        let owner = if report["node"].is_object() {
            &report["node"]
        } else {
            &report["change"]
        };
        let mut output = format!(
            "\n{}\n{}",
            paint(id, 1, color),
            render_owner(owner, Notation::Symbols)
        );
        if report["incoming"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            let _ = write!(output, "\n\n{}", paint("Referenced by", 1, color));
            for reference in values(report, "incoming") {
                let _ = write!(
                    output,
                    "\n  {} ({})",
                    string(reference, "from"),
                    string(reference, "field")
                );
            }
        }
        if report["linkResolutions"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            let _ = write!(output, "\n\n{}", paint("Repository links", 1, color));
            for item in values(report, "linkResolutions") {
                let label = if item["resolved"] == true {
                    paint("ok   ", 32, color)
                } else {
                    paint("stale", 31, color)
                };
                let link = &item["link"];
                let _ = write!(
                    output,
                    "\n  {label} {} {}",
                    string(link, "kind"),
                    string(link, "ref")
                );
                if let Some(reason) = item["reason"].as_str() {
                    let _ = write!(output, "{}", paint(&format!("  ({reason})"), 2, color));
                }
            }
        }
        output
    }

    pub(crate) enum Notation {
        Symbols,
        Ascii,
    }

    pub(crate) fn render_owner(owner: &Value, notation: Notation) -> String {
        let kind = owner["kind"].as_str().unwrap_or("change");
        let is_node = kind != "change";
        let id = string(owner, "id");
        let status = string(owner, if is_node { "status" } else { "lifecycle" });
        let (header, arrow, link_marker) = match notation {
            Notation::Symbols => {
                let glyph = match kind {
                    "goal" => "◇",
                    "invariant" => "□",
                    "decision" => "⊳",
                    "assumption" => "~",
                    "unknown" => "?",
                    "evidence" => "⊢",
                    "change" => "Δ",
                    _ => "",
                };
                (format!("{glyph} {id}  [{status}]"), "→", "↳")
            }
            Notation::Ascii => (format!("[{kind}] {id} ({status})"), "->", "->"),
        };
        let label = if kind == "invariant" {
            "rule"
        } else {
            "statement"
        };
        let mut rendered = format!("{header}\n  {label}: {}", string(owner, "statement"));
        if is_node {
            let mut relations: Vec<_> = values(owner, "relations").collect();
            relations.sort_by(|left, right| {
                compare_semantic_text(string(left, "kind"), string(right, "kind"))
                    .then_with(|| compare_semantic_text(string(left, "to"), string(right, "to")))
            });
            for relation in relations {
                let _ = write!(
                    rendered,
                    "\n  {arrow} {} {}",
                    string(relation, "kind"),
                    string(relation, "to")
                );
            }
        } else {
            for (field, kind) in CHANGE_REF_FIELDS {
                let mut ids: Vec<_> = strings(owner, field).collect();
                ids.sort_by(|left, right| compare_semantic_text(left, right));
                let prefix = if kind == "unknown" {
                    "?".to_owned()
                } else {
                    format!("{arrow} {kind}")
                };
                for id in ids {
                    let _ = write!(rendered, "\n  {prefix} {id}");
                }
            }
        }
        let mut links: Vec<_> = values(owner, "repositoryLinks")
            .map(|link| {
                let reference = string(link, "ref");
                if link["kind"] == "file" {
                    format!("file:{reference}")
                } else {
                    reference.to_owned()
                }
            })
            .collect();
        links.sort_by(|left, right| compare_semantic_text(left, right));
        for link in links {
            let _ = write!(rendered, "\n  {link_marker} link {link}");
        }
        let mut tags: Vec<_> = strings(owner, "tags").collect();
        tags.sort_by(|left, right| compare_semantic_text(left, right));
        if !tags.is_empty() {
            let _ = write!(rendered, "\n  # {}", tags.join(", "));
        }
        rendered
    }
}

#[cfg(all(test, feature = "native-only", any(unix, windows)))]
mod tests {
    use super::*;

    #[test]
    fn resolve_links_uses_repository_link_index_without_stripping_diagnostics() {
        let facts = json!({
            "graph": {
                "nodes": [
                    {"id": "sym:function:src/lib.rs:ok", "kind": "function", "name": "ok", "filePath": "src/lib.rs"},
                    {"id": "sym:type:src/lib.rs:moved", "kind": "type", "name": "moved", "filePath": "src/lib.rs"},
                    {"id": "sym:function:src/lib.rs:dup", "kind": "function", "name": "dup", "filePath": "src/lib.rs"},
                    {"id": "sym:function:src/lib.rs:dup#2", "kind": "function", "name": "dup", "filePath": "src/lib.rs"}
                ],
                "edges": []
            },
            "claims": [],
            "evidence": []
        });
        let links = [
            json!({"kind": "symbol", "ref": "sym:function:src/lib.rs:ok"}),
            json!({"kind": "symbol", "ref": "sym:function:src/lib.rs:gone"}),
            json!({"kind": "symbol", "ref": "sym:function:src/lib.rs:moved"}),
            json!({"kind": "symbol", "ref": "sym:function:src/lib.rs:dup#2"}),
            json!({"kind": "symbol", "ref": "sym:function:src/lib.rs:ok:12"}),
        ];
        let refs: Vec<&Value> = links.iter().collect();
        let resolved = resolve_links("invariant.x", &refs, &facts);
        assert_eq!(
            resolved[0],
            json!({"ownerId": "invariant.x", "link": links[0], "resolved": true})
        );
        assert_eq!(resolved[1]["reasonCode"], "symbol_gone");
        assert_eq!(resolved[2]["reasonCode"], "role_removed");
        assert_eq!(
            resolved[2]["candidates"],
            json!(["sym:type:src/lib.rs:moved"])
        );
        assert_eq!(resolved[3]["reasonCode"], "ambiguous");
        assert_eq!(
            resolved[3]["candidates"],
            json!(["sym:function:src/lib.rs:dup", "sym:function:src/lib.rs:dup#2"])
        );
        assert_eq!(
            resolved[4],
            json!({"ownerId": "invariant.x", "link": links[4], "resolved": true, "legacy": true})
        );
    }
}
