//! Workspace evidence for explicitly partial, ordinary captured inputs.
use super::{Result, text};
use crate::CapturedSources;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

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
        for (i, p) in list.iter().enumerate() {
            let p = p.as_str().ok_or("unsupported workspace pattern")?;
            let base = p.strip_suffix("/*").unwrap_or(p);
            if base.contains(['*', '!', '?', '[', ']', '\\'])
                || base.split('/').any(|s| matches!(s, "" | "." | ".."))
            {
                return Err(format!("unsupported workspace pattern: {p}"));
            }
            let key = if members.is_array() {
                "workspaces"
            } else {
                "workspaces.packages"
            };
            let abs = if root == "." {
                base.into()
            } else {
                format!("{root}/{base}")
            };
            patterns.push((
                abs,
                p.ends_with("/*"),
                json!({"manifestPath":path,"field":format!("{key}[{i}]"),"value":p}),
            ));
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
