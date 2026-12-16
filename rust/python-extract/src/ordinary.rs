use super::{
    Import, ImportKind, LimitationKind, Node, Positions, PythonLimitation, ReferenceRequired,
};
use std::collections::BTreeSet;

pub(super) fn limitations(
    root: Node<'_>,
    path: &str,
    positions: &Positions<'_>,
    imports: &[Import],
    output: &mut Vec<PythonLimitation>,
) -> Result<(), ReferenceRequired> {
    let mut dynamic = BTreeSet::from(["importlib.import_module".to_owned()]);
    let mut paths = BTreeSet::from(["sys.path".to_owned()]);
    for import in imports {
        for name in &import.names {
            let local = name.alias.as_ref().unwrap_or(&name.name);
            match (
                import.kind,
                import.module.as_deref(),
                name.name.split('.').next(),
            ) {
                (ImportKind::Import, _, Some("importlib")) => {
                    dynamic.insert(format!(
                        "{}.import_module",
                        name.alias.as_deref().unwrap_or("importlib")
                    ));
                }
                (ImportKind::Import, _, Some("sys")) => {
                    paths.insert(format!("{}.path", name.alias.as_deref().unwrap_or("sys")));
                }
                (ImportKind::From, Some("sys"), Some("path")) => {
                    paths.insert(local.clone());
                }
                (ImportKind::From, Some("importlib"), Some("import_module")) => {
                    dynamic.insert(local.clone());
                }
                _ => {}
            }
        }
    }
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let mut cursor = node.walk();
        pending.extend(node.named_children(&mut cursor));
        if node.kind() != "call" {
            continue;
        }
        let callee = node
            .child_by_field_name("function")
            .ok_or(ReferenceRequired::Syntax)?;
        let name = &positions.source[callee.byte_range()];
        let (kind, detail) = match name {
            "__import__" => (
                LimitationKind::DynamicImport,
                "__import__ calls are dynamic and are not resolved",
            ),
            "exec" => (
                LimitationKind::DynamicImport,
                "exec calls can perform imports that static extraction cannot resolve",
            ),
            call if dynamic.contains(call) => (
                LimitationKind::DynamicImport,
                "importlib.import_module calls are dynamic and are not resolved",
            ),
            call if call.rsplit_once('.').is_some_and(|(key, action)| {
                paths.contains(key) && matches!(action, "append" | "extend" | "insert" | "remove")
            }) =>
            {
                (
                    LimitationKind::SysPathMutation,
                    "sys.path mutation can change import resolution at runtime",
                )
            }
            _ => continue,
        };
        output.push(PythonLimitation {
            kind,
            rel_path: path.into(),
            detail: detail.into(),
            range: positions.range(node.start_byte(), node.end_byte()),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::*;
    #[test]
    fn ordinary_star_import_keeps_the_unknown_names_visible() {
        let inputs = PythonGraphInput {
            repository_identity: "repo:sample".into(),
            files: vec![
                PythonGraphFile {
                    rel_path: "values.py".into(),
                    content: "def item(): pass\n".into(),
                    role: PythonGraphRole::Source,
                },
                PythonGraphFile {
                    rel_path: "a.py".into(),
                    content: "from values import *  # local exports\n".into(),
                    role: PythonGraphRole::Source,
                },
            ],
        };
        assert_eq!(
            python_graph_facts(&inputs).unwrap_err(),
            ReferenceRequired::Import
        );
        let facts = python_ordinary_graph_facts(&inputs).unwrap();
        assert!(
            facts["reasonsByPath"]["a.py"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason.as_str().unwrap().starts_with("star-import:1:"))
        );
        assert!(
            facts["factsByPath"]["a.py"]
                .as_array()
                .unwrap()
                .iter()
                .all(|fact| fact["kind"] != "calls")
        );
    }

    #[test]
    fn ordinary_runtime_aliases_stay_local_and_never_relax_strict_mode() {
        let inputs=PythonGraphInput{repository_identity:"repo:sample".into(),files:vec![
            PythonGraphFile{rel_path:"a.py".into(),content:"import sys as s\nfrom importlib import import_module as load\ns.path.insert(0, 'src')\nload('local')\n".into(),role:PythonGraphRole::Source},
            PythonGraphFile{rel_path:"b.py".into(),content:"load('other')\nother.path.append(1)\n".into(),role:PythonGraphRole::Source}
        ]};
        assert_eq!(
            python_graph_facts(&inputs).unwrap_err(),
            ReferenceRequired::RuntimeImport
        );
        let facts = python_ordinary_graph_facts(&inputs).unwrap();
        let reasons = facts["reasonsByPath"]["a.py"].as_array().unwrap();
        assert!(
            reasons
                .iter()
                .any(|r| r.as_str().unwrap().starts_with("sys-path-mutation:3:"))
        );
        assert!(
            reasons
                .iter()
                .any(|r| r.as_str().unwrap().starts_with("dynamic-import:4:"))
        );
        assert!(
            facts["reasonsByPath"]["b.py"]
                .as_array()
                .is_none_or(Vec::is_empty)
        );
    }
}
