//! Workspace evidence for explicitly partial, ordinary captured inputs.
use super::{Result, text};
use crate::CapturedSources;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// Resolve only direct paths and one-level child globs against the captured
// manifests. A declaration must never trigger another filesystem walk.
fn member_pattern(
    root: &str,
    path: &str,
    field: &str,
    index: usize,
    pattern: &str,
) -> Result<(String, bool, Value)> {
    let base = pattern.strip_suffix("/*").unwrap_or(pattern);
    if base.contains(['*', '!', '?', '[', ']', '\\', ':', '\0', '\r', '\n'])
        || base.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(format!("unsupported workspace pattern: {pattern}"));
    }
    let base = if root == "." {
        base.to_owned()
    } else {
        format!("{root}/{base}")
    };
    Ok((
        base,
        pattern.ends_with("/*"),
        json!({"manifestPath":path,"field":format!("{field}[{index}]"),"value":pattern}),
    ))
}

pub(super) fn layout(sources: &CapturedSources) -> Result<Value> {
    let mut packages = BTreeMap::new();
    let mut conflicts = BTreeSet::new();
    let mut patterns = Vec::new();
    let mut candidates = Vec::new();
    let mut diagnostics = Vec::new();
    for (path, contents) in &sources.files {
        let path = Path::new(path);
        let leaf = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid captured path")?;
        if !matches!(leaf, "package.json" | "pyproject.toml" | "Cargo.toml") {
            continue;
        }
        let path = path
            .strip_prefix(sources.root())
            .map_err(|e| e.to_string())?
            .to_str()
            .ok_or("invalid package path")?
            .replace('\\', "/");
        let root = path.rsplit_once('/').map_or(".", |(parent, _)| parent);
        #[cfg(feature = "partial-index")]
        if leaf != "package.json" {
            let Ok(value) = contents.parse::<toml::Table>() else {
                diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[root],"message":"Unreadable project manifest","evidence":[]}));
                continue;
            };
            let section = if leaf == "Cargo.toml" {
                "package"
            } else {
                "project"
            };
            if let Some(name) = value
                .get(section)
                .and_then(|t| t.get("name"))
                .and_then(toml::Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let evidence =
                    json!({"manifestPath":path,"field":format!("{section}.name"),"value":name});
                register(&mut packages, &mut conflicts, root, name, evidence);
            }
            // A virtual uv workspace can declare members without a project name.
            if leaf == "pyproject.toml"
                && let Some(members) = value
                    .get("tool")
                    .and_then(|t| t.get("uv"))
                    .and_then(|uv| uv.get("workspace"))
                    .and_then(|workspace| workspace.get("members"))
            {
                let list = members.as_array().ok_or("unsupported uv workspace list")?;
                for (i, item) in list.iter().enumerate() {
                    let pattern = item.as_str().ok_or("unsupported uv workspace pattern")?;
                    patterns.push(member_pattern(
                        root,
                        &path,
                        "tool.uv.workspace.members",
                        i,
                        pattern,
                    )?);
                }
            }
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(contents) else {
            diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[root],"message":"Unreadable package manifest","evidence":[]}));
            continue;
        };
        if let Some(identity) = value["name"].as_str().filter(|n| !n.trim().is_empty()) {
            let evidence = json!({"manifestPath":path,"field":"name","value":identity});
            register(&mut packages, &mut conflicts, root, identity, evidence);
        }
        let members = &value["workspaces"];
        if members.is_null() {
            continue;
        }
        let list = members
            .as_array()
            .or_else(|| members["packages"].as_array())
            .ok_or("unsupported workspace list")?;
        let field = if members.is_array() {
            "workspaces"
        } else {
            "workspaces.packages"
        };
        for (i, item) in list.iter().enumerate() {
            let pattern = item.as_str().ok_or("unsupported workspace pattern")?;
            patterns.push(member_pattern(root, &path, field, i, pattern)?);
        }
    }
    for root in conflicts {
        if let Some((_, evidence)) = packages.remove(&root) {
            diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[root],
                "message":"Different package names at one root","evidence":evidence}));
        }
    }
    let mut groups = BTreeMap::<String, Vec<String>>::new();
    let mut declared = BTreeSet::new();
    for (root, (identity, evidence)) in &mut packages {
        for (base, glob, record) in &patterns {
            if (!glob && base == root)
                || (*glob
                    && root
                        .rsplit_once('/')
                        .is_some_and(|(directory, _)| directory == base))
            {
                declared.insert(root.clone());
                evidence.push(record.clone());
            }
        }
        if root
            .rsplit_once('/')
            .is_some_and(|(directory, _)| matches!(directory, "apps" | "packages"))
        {
            candidates.push(json!({"root":root,"reason":"conventional-directory"}));
        }
        evidence.sort_by(|a, b| a["manifestPath"].as_str().cmp(&b["manifestPath"].as_str()));
        groups
            .entry(identity.clone())
            .or_default()
            .push(root.clone());
    }
    let mut ignored = BTreeSet::new();
    for (name, roots) in groups.iter().filter(|(_, r)| r.len() > 1) {
        let members = roots
            .iter()
            .filter(|r| declared.contains(*r))
            .collect::<Vec<_>>();
        let mut evidence = roots
            .iter()
            .flat_map(|r| packages[r].1.iter().cloned())
            .collect::<Vec<_>>();
        evidence.sort_by(|a, b| a["manifestPath"].as_str().cmp(&b["manifestPath"].as_str()));
        let mut losers = roots.clone();
        let message = if let [member] = members.as_slice() {
            losers.retain(|root| root != *member);
            format!(
                "Workspace identity '{name}' is claimed at multiple roots; the declared workspace member '{member}' keeps it."
            )
        } else {
            format!("Workspace identity '{name}' is ambiguous.")
        };
        diagnostics.push(
            json!({"code":"AMBIGUOUS_LAYOUT","message":message,"roots":losers,"evidence":evidence}),
        );
        ignored.extend(losers);
    }
    let nodes=packages.into_iter().filter(|(root,_)|!ignored.contains(root))
        .map(|(root,(name,evidence))|json!({"id":format!("workspace:{root}"),"kind":"package","root":root,"identity":name,"evidence":evidence})).collect::<Vec<_>>();
    Ok(json!({"nodes":nodes,"candidates":candidates,"diagnostics":diagnostics}))
}

fn register(
    packages: &mut BTreeMap<String, (String, Vec<Value>)>,
    conflicts: &mut BTreeSet<String>,
    root: &str,
    identity: &str,
    evidence: Value,
) {
    let (name, records) = packages
        .entry(root.to_owned())
        .or_insert_with(|| (identity.to_owned(), Vec::new()));
    if name != identity {
        conflicts.insert(root.to_owned());
    }
    records.push(evidence);
}

pub(crate) fn parent<'a>(nodes: &'a [Value], path: &str) -> Option<&'a Value> {
    nodes
        .iter()
        .filter_map(|unit| {
            let root = unit["root"].as_str()?;
            (root != path
                && (root == "." || path.strip_prefix(root).is_some_and(|s| s.starts_with('/'))))
            .then_some((root, unit))
        })
        .max_by_key(|(root, _)| if *root == "." { 0 } else { root.len() })
        .map(|(_, unit)| unit)
}

pub(crate) fn project(repository: &str, layout: &Value, rows: &Value) -> Result<Value> {
    let nodes = layout["nodes"]
        .as_array()
        .ok_or("missing workspace nodes")?;
    let mut edges = Vec::new();
    for artifact in rows["graph"]["nodes"].as_array().ok_or("missing graph")? {
        if !matches!(
            artifact["kind"].as_str(),
            Some("document" | "migration" | "module" | "test")
        ) {
            continue;
        }
        let path = text(artifact, "filePath")?;
        if let Some(unit) = parent(nodes, path) {
            let from = text(artifact, "id")?;
            let to = text(unit, "id")?;
            edges.push(json!({"id":format!("contained_in_workspace:{from}->{to}"),"kind":"contained_in_workspace","from":from,"to":to,"evidence":unit["evidence"]}));
        }
    }
    for unit in nodes {
        let id = text(unit, "id")?;
        let to = parent(nodes, text(unit, "root")?)
            .map(|owner| text(owner, "id"))
            .transpose()?
            .unwrap_or(repository);
        edges.push(json!({"id":format!("workspace_member_of:{id}->{to}"),"kind":"workspace_member_of","from":id,"to":to,"evidence":unit["evidence"]}));
    }
    edges.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(
        json!({"schemaVersion":1,"repositoryId":repository,"nodes":nodes,"edges":edges,
        "candidates":layout["candidates"],"diagnostics":layout["diagnostics"]}),
    )
}

#[cfg(all(test, feature = "partial-index"))]
mod tests {
    use super::*;
    use crate::acquire::{normal_root, retain_mixed};
    use std::fs;

    const CLAIM: &str = "[project]\nname = 'shared'\n";

    fn workspace(manifests: &[(&str, &str)], excluded: Option<&str>) -> Result<Value> {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        let config = json!({"repositoryRoot":root, "version":2, "selectionMode":"globs-v1",
            "languages":{"python":"on"}});
        fs::write(root.join("main.py"), "pass\n").unwrap();
        let mut candidates = vec![json!({"relPath":"main.py","language":"python",
            "selectionDecision":"selected","reason":"SELECTED"})];
        for &(path, contents) in manifests {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, contents).unwrap();
            let reason = if Some(path) == excluded {
                "EXCLUDE_MATCH"
            } else {
                "INCLUDE_MISS"
            };
            candidates.push(
                json!({"relPath":path,"language":"unknown","selectionDecision":"excluded",
                "analysisOutcome":"not_applicable","reason":reason}),
            );
        }
        let discovery = json!({"candidates":candidates,"files":[{"relPath":"main.py",
            "language":"python","role":"source","content":"pass\n"}],"dependencies":[]});
        let captured = retain_mixed(&root, &config, &discovery, true, excluded.is_some())?;
        layout(&captured)
    }

    #[test]
    fn one_declared_uv_member_keeps_its_identity_and_evidence() {
        let result = workspace(
            &[
                (
                    "tools/pyproject.toml",
                    "[tool.uv.workspace]\nmembers = ['libs/*', 'libs/core']\n",
                ),
                ("tools/libs/core/pyproject.toml", CLAIM),
                ("libs/core/pyproject.toml", CLAIM),
            ],
            None,
        )
        .unwrap();
        assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
        let unit = &result["nodes"][0];
        assert_eq!(unit["id"], "workspace:tools/libs/core");
        assert_eq!(unit["identity"], "shared");
        assert_eq!(
            unit["evidence"],
            json!([
                {"manifestPath":"tools/libs/core/pyproject.toml","field":"project.name","value":"shared"},
                {"manifestPath":"tools/pyproject.toml","field":"tool.uv.workspace.members[0]","value":"libs/*"},
                {"manifestPath":"tools/pyproject.toml","field":"tool.uv.workspace.members[1]","value":"libs/core"}
            ])
        );
        assert_eq!(result["diagnostics"][0]["code"], "AMBIGUOUS_LAYOUT");
        assert_eq!(result["diagnostics"][0]["roots"], json!(["libs/core"]));
    }

    #[test]
    fn zero_or_multiple_declared_uv_claimants_are_ambiguous() {
        for pattern in ["other/*", "libs/*"] {
            let manifest = format!("[tool.uv.workspace]\nmembers = ['{pattern}']\n");
            let result = workspace(
                &[
                    ("pyproject.toml", &manifest),
                    ("libs/a/pyproject.toml", CLAIM),
                    ("libs/b/pyproject.toml", CLAIM),
                ],
                None,
            )
            .unwrap();
            assert_eq!(result["nodes"], json!([]));
            assert_eq!(result["diagnostics"][0]["code"], "AMBIGUOUS_LAYOUT");
            assert_eq!(
                result["diagnostics"][0]["roots"],
                json!(["libs/a", "libs/b"])
            );
        }
    }

    #[test]
    fn uv_patterns_cannot_restore_an_excluded_manifest() {
        let duplicate = "libs/b/pyproject.toml";
        let result = workspace(
            &[
                (
                    "pyproject.toml",
                    "[tool.uv.workspace]\nmembers = ['libs/*']\n",
                ),
                ("libs/a/pyproject.toml", CLAIM),
                (duplicate, CLAIM),
            ],
            Some(duplicate),
        )
        .unwrap();
        assert_eq!(result["diagnostics"], json!([]));
        assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(result["nodes"][0]["root"], "libs/a");
    }

    #[test]
    fn malformed_or_escaping_uv_patterns_are_refused() {
        for members in [
            "'libs/*'",
            "[7]",
            "['/abs']",
            "['C:/abs']",
            "['../escape']",
            "['nested/../escape']",
            "['.']",
            "['libs/**']",
        ] {
            let manifest = format!("[tool.uv.workspace]\nmembers = {members}\n");
            assert!(
                workspace(&[("pyproject.toml", &manifest)], None).is_err(),
                "{members}"
            );
        }
    }
}
