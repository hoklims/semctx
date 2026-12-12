use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::{Model, string, values};

struct Symbol<'a> {
    kind: &'a str,
    path: &'a str,
    coordinate: String,
    name: &'a str,
    collision: bool,
}

fn symbol(id: &str) -> Option<Symbol<'_>> {
    let parts: Vec<_> = id.split(':').collect();
    let ["sym", kind, path, qualified] = parts.as_slice() else {
        return None;
    };
    let (scope, last) = qualified.rsplit_once('.').unwrap_or(("", qualified));
    if kind.is_empty() || path.is_empty() || last.is_empty() {
        return None;
    }
    let name = last
        .rsplit_once('#')
        .filter(|(name, ordinal)| {
            !name.is_empty()
                && !ordinal.is_empty()
                && ordinal.bytes().all(|byte| byte.is_ascii_digit())
                && !name.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        })
        .map(|(name, _)| name);
    let collision = name.is_some();
    let name = name.unwrap_or(last);
    let coordinate = if qualified.contains('.') {
        format!("{scope}.{name}")
    } else {
        name.to_owned()
    };
    Some(Symbol {
        kind,
        path,
        coordinate,
        name,
        collision,
    })
}

#[derive(Default)]
pub(crate) struct Index<'a> {
    nodes: BTreeSet<&'a str>,
    files: BTreeMap<&'a str, Vec<&'a str>>,
    claims: BTreeSet<&'a str>,
    evidence: BTreeSet<&'a str>,
    coordinates: BTreeMap<String, Vec<&'a str>>,
    coordinate_kinds: BTreeMap<String, Vec<&'a str>>,
    names: BTreeMap<String, Vec<&'a str>>,
}

fn append<'a>(map: &mut BTreeMap<String, Vec<&'a str>>, key: String, id: &'a str) {
    map.entry(key).or_default().push(id);
}

fn coordinate_key(item: &Symbol<'_>) -> String {
    format!("{}\0{}", item.path, item.coordinate)
}
fn kind_key(item: &Symbol<'_>) -> String {
    format!("{}\0{}\0{}", item.path, item.kind, item.coordinate)
}
fn name_key(path: &str, kind: &str, name: &str) -> String {
    format!("{path}\0{kind}\0{name}")
}

impl<'a> Index<'a> {
    pub(crate) fn new(facts: &'a Value) -> Self {
        let mut index = Self::default();
        for node in values(&facts["graph"], "nodes") {
            let id = string(node, "id");
            index.nodes.insert(id);
            if let Some(path) = node["filePath"].as_str() {
                index.files.entry(path).or_default().push(id);
            }
            if let Some(item) = symbol(id) {
                append(&mut index.coordinates, coordinate_key(&item), id);
                append(&mut index.coordinate_kinds, kind_key(&item), id);
                append(
                    &mut index.names,
                    name_key(item.path, item.kind, item.name),
                    id,
                );
            }
        }
        index.claims = values(facts, "claims")
            .map(|item| string(item, "id"))
            .collect();
        index.evidence = values(facts, "evidence")
            .map(|item| string(item, "id"))
            .collect();
        index
    }

    fn symbols_in_file(&self, path: &str) -> Vec<&str> {
        self.files
            .get(path)
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| symbol(id).is_some())
            .collect()
    }

    pub(crate) fn contains_node(&self, id: &str) -> bool {
        self.nodes.contains(id)
    }

    pub(crate) fn resolve(&self, link: &Value) -> Value {
        let reference = string(link, "ref");
        let (resolved, code, reason) = match string(link, "kind") {
            "symbol" => return self.resolve_symbol(reference),
            "file" => (
                self.files.get(reference).is_some_and(|ids| !ids.is_empty()),
                "path_absent",
                "no indexed file matches this path".into(),
            ),
            "claim" => (
                self.claims.contains(reference),
                "claim_absent",
                "claim id not found in the graph".into(),
            ),
            "evidence" => (
                self.evidence.contains(reference),
                "evidence_absent",
                "evidence id not found in the graph".into(),
            ),
            kind => (
                self.nodes.contains(reference),
                "node_absent",
                format!("{kind} node id not found in the graph"),
            ),
        };
        if resolved {
            json!({"resolved":true})
        } else {
            unresolved(code, &reason, &[])
        }
    }

    fn resolve_legacy(&self, reference: &str, path: &str, kind: &str, name: &str) -> Value {
        let by_name = self
            .names
            .get(&name_key(path, kind, name))
            .map(Vec::as_slice)
            .unwrap_or_default();
        if self.nodes.contains(reference) {
            return json!({"resolved":true,"legacy":true,"target":reference});
        }
        if let [id] = by_name {
            return json!({"resolved":true,"legacy":true,"target":id});
        }
        if by_name.len() > 1 {
            return unresolved(
                "ambiguous",
                "deprecated line-bearing anchor matches more than one symbol; re-anchor it explicitly",
                by_name,
            );
        }
        unresolved(
            "symbol_gone",
            "deprecated line-bearing anchor names a symbol this repository no longer contains",
            &self.symbols_in_file(path),
        )
    }

    fn resolve_symbol(&self, reference: &str) -> Value {
        let parts: Vec<_> = reference.split(':').collect();
        if let ["sym", kind, path, name, line] = parts.as_slice()
            && !kind.is_empty()
            && !path.is_empty()
            && !name.is_empty()
            && !line.is_empty()
            && line.bytes().all(|byte| byte.is_ascii_digit())
        {
            return self.resolve_legacy(reference, path, kind, name);
        }
        let Some(item) = symbol(reference) else {
            return unresolved("symbol_gone", "symbol node id not found in the graph", &[]);
        };
        let same_kind = self
            .coordinate_kinds
            .get(&kind_key(&item))
            .map(Vec::as_slice)
            .unwrap_or_default();
        if item.collision {
            return unresolved(
                "ambiguous",
                "a '#N' collision discriminator follows source order and is not an anchorable address",
                same_kind,
            );
        }
        if self.nodes.contains(reference) {
            return json!({"resolved":true});
        }
        if !same_kind.is_empty() {
            return unresolved(
                "ambiguous",
                &format!(
                    "several {} declarations share this coordinate; none of them owns the unqualified anchor",
                    item.kind
                ),
                same_kind,
            );
        }
        let at_coordinate = self
            .coordinates
            .get(&coordinate_key(&item))
            .map(Vec::as_slice)
            .unwrap_or_default();
        if !at_coordinate.is_empty() {
            return unresolved(
                "role_removed",
                &format!("no {} is declared at this coordinate any more", item.kind),
                at_coordinate,
            );
        }
        let elsewhere = self
            .names
            .get(&name_key(item.path, item.kind, item.name))
            .map(Vec::as_slice)
            .unwrap_or_default();
        if elsewhere.len() > 1 {
            return unresolved(
                "ambiguous",
                "several symbols of this kind and name exist in the file, none at the anchored scope",
                elsewhere,
            );
        }
        unresolved(
            "symbol_gone",
            "symbol node id not found in the graph",
            elsewhere,
        )
    }
}

// A resolved fact need not have a coordinate. Only files can fan out to
// multiple repository nodes. Legacy anchors must use the resolver's exact match.
pub(crate) fn coordinate_resolver(
    facts: &Value,
) -> impl Fn(&Value) -> Result<Vec<String>, Value> + '_ {
    let index = Index::new(facts);
    move |link| {
        let resolution = index.resolve(link);
        if resolution["resolved"] != true {
            return Err(resolution);
        }
        let reference = string(link, "ref");
        Ok(match string(link, "kind") {
            "claim" | "evidence" => Vec::new(),
            "file" => index.files[reference]
                .iter()
                .copied()
                .map(str::to_owned)
                .collect(),
            _ => vec![
                resolution["target"]
                    .as_str()
                    .unwrap_or(reference)
                    .to_owned(),
            ],
        })
    }
}

fn unresolved(code: &str, reason: &str, candidates: &[&str]) -> Value {
    let mut resolution = json!({"resolved":false,"reason":reason,"reasonCode":code});
    if !candidates.is_empty() {
        let mut candidates = candidates.to_vec();
        candidates.sort_by(|left, right| crate::semantic_check::compare_semantic_text(left, right));
        candidates.dedup();
        candidates.truncate(8);
        resolution["candidates"] = json!(candidates);
    }
    resolution
}

pub(super) fn inspect(model: &Model, facts: Option<&Value>) -> (Vec<Value>, Vec<Value>, usize) {
    let index = facts.map(Index::new);
    let mut stale = Vec::new();
    let mut anchors = Vec::new();
    let mut unobservable = 0;
    for (owner, kind) in model
        .nodes
        .iter()
        .map(|node| (node, string(node, "kind")))
        .chain(model.changes.iter().map(|change| (change, "change")))
    {
        for link in values(owner, "repositoryLinks") {
            let id = string(owner, "id");
            let reference = string(link, "ref");
            if matches!(kind, "goal" | "invariant" | "decision") && link["kind"] == "symbol" {
                anchors.push(json!({"code":"DURABLE_ANCHOR_IS_TRANSIENT","severity":"warning","ownerId":id,"ownerKind":kind,"ref":reference,
                    "message":format!("{kind} \"{id}\" anchors on a symbol coordinate ({reference}); durable intent should anchor on inv:, cap: or contract:")}));
            }
            let Some(index) = &index else {
                unobservable += 1;
                continue;
            };
            let mut resolved = index.resolve(link);
            if resolved["resolved"] == false {
                resolved["ownerId"] = owner["id"].clone();
                resolved["link"] = link.clone();
                stale.push(resolved);
            } else if resolved["legacy"] == true {
                anchors.push(json!({"code":"DEPRECATED_SYMBOL_ANCHOR","severity":"warning","ownerId":id,"ownerKind":"link","ref":reference,
                    "message":format!("\"{id}\" resolves only through the deprecated line-bearing anchor {reference}; run 'semctx migrate anchors'")}));
            }
        }
    }
    stale.sort_by(|left, right| {
        crate::semantic_check::compare_semantic_text(
            string(left, "ownerId"),
            string(right, "ownerId"),
        )
        .then_with(|| {
            crate::semantic_check::compare_semantic_text(
                string(&left["link"], "kind"),
                string(&right["link"], "kind"),
            )
        })
        .then_with(|| {
            crate::semantic_check::compare_semantic_text(
                string(&left["link"], "ref"),
                string(&right["link"], "ref"),
            )
        })
    });
    anchors.sort_by(|left, right| {
        (left["code"] == "DEPRECATED_SYMBOL_ANCHOR")
            .cmp(&(right["code"] == "DEPRECATED_SYMBOL_ANCHOR"))
            .then_with(|| {
                crate::semantic_check::compare_semantic_text(
                    string(left, "ownerId"),
                    string(right, "ownerId"),
                )
            })
            .then_with(|| {
                crate::semantic_check::compare_semantic_text(
                    string(left, "ref"),
                    string(right, "ref"),
                )
            })
    });
    (stale, anchors, unobservable)
}
