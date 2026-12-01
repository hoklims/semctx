use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

const REACHABILITY_EDGES: [&str; 10] = [
    "calls",
    "implements_capability",
    "constrained_by",
    "tested_by",
    "covers",
    "declares",
    "related_to",
    "documents",
    "decides",
    "references",
];

#[derive(Deserialize)]
pub struct PackGraph {
    pub nodes: Vec<PackNode>,
    pub edges: Vec<PackEdge>,
    pub entrypoints: Vec<String>,
}

#[derive(Deserialize)]
pub struct PackNode {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
pub struct PackEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackTraversal<'graph> {
    pub reachable: Vec<(&'graph str, u8)>,
    pub impact_paths: Vec<PackImpactPath<'graph>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackImpactPath<'graph> {
    pub node_ids: Vec<&'graph str>,
    pub edge_kinds: Vec<&'static str>,
    pub description: String,
}

struct Index<'graph> {
    names: HashMap<&'graph str, &'graph str>,
    outgoing: HashMap<&'graph str, Vec<&'graph PackEdge>>,
    incoming: HashMap<&'graph str, Vec<&'graph PackEdge>>,
}

impl<'graph> Index<'graph> {
    fn new(graph: &'graph PackGraph) -> Self {
        let names = graph
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node.name.as_str()))
            .collect();
        let mut outgoing: HashMap<_, Vec<_>> = HashMap::new();
        let mut incoming: HashMap<_, Vec<_>> = HashMap::new();
        for edge in &graph.edges {
            outgoing.entry(edge.from.as_str()).or_default().push(edge);
            incoming.entry(edge.to.as_str()).or_default().push(edge);
        }
        Self {
            names,
            outgoing,
            incoming,
        }
    }

    fn reachable(&self, entrypoints: &'graph [String]) -> Vec<(&'graph str, u8)> {
        let mut ordered = Vec::new();
        let mut visited = HashSet::new();
        for seed in entrypoints.iter().map(String::as_str) {
            if self.names.contains_key(seed) && visited.insert(seed) {
                ordered.push((seed, 0));
            }
        }
        let mut head = 0;
        while let Some(&(id, hops)) = ordered.get(head) {
            head += 1;
            if hops == 4 {
                continue;
            }
            let outgoing = self
                .outgoing
                .get(id)
                .into_iter()
                .flatten()
                .map(|edge| (edge.kind.as_str(), edge.to.as_str()));
            let incoming = self
                .incoming
                .get(id)
                .into_iter()
                .flatten()
                .map(|edge| (edge.kind.as_str(), edge.from.as_str()));
            for (kind, next) in outgoing.chain(incoming) {
                if REACHABILITY_EDGES.contains(&kind) && visited.insert(next) {
                    ordered.push((next, hops + 1));
                }
            }
        }
        ordered
    }

    fn impact_paths(&self, entrypoints: &'graph [String]) -> Vec<PackImpactPath<'graph>> {
        let mut paths = Vec::new();
        let mut visited_paths = HashSet::new();
        let mut visited_entries = HashSet::new();
        for seed in entrypoints.iter().map(String::as_str) {
            if visited_entries.insert(seed) {
                self.walk_paths(seed, &mut vec![seed], &mut visited_paths, &mut paths);
            }
        }
        paths.sort_by_cached_key(|path| {
            (
                std::cmp::Reverse(path.node_ids.len()),
                path.node_ids.join(",").encode_utf16().collect::<Vec<_>>(),
            )
        });
        paths.truncate(6);
        paths
    }

    fn walk_paths(
        &self,
        id: &'graph str,
        trail: &mut Vec<&'graph str>,
        visited: &mut HashSet<String>,
        paths: &mut Vec<PackImpactPath<'graph>>,
    ) {
        let mut walked = false;
        if trail.len() < 6 {
            for edge in self.outgoing.get(id).into_iter().flatten() {
                let next = edge.to.as_str();
                if edge.kind == "calls" && !trail.contains(&next) {
                    walked = true;
                    trail.push(next);
                    self.walk_paths(next, trail, visited, paths);
                    trail.pop();
                }
            }
        }
        if !walked && trail.len() > 1 && visited.insert(trail.join(">")) {
            paths.push(PackImpactPath {
                node_ids: trail.clone(),
                edge_kinds: vec!["calls"; trail.len() - 1],
                description: trail
                    .iter()
                    .map(|id| self.names.get(id).copied().unwrap_or(id))
                    .collect::<Vec<_>>()
                    .join(" -> "),
            });
        }
    }
}

pub fn traverse_pack_graph(graph: &PackGraph) -> PackTraversal<'_> {
    let index = Index::new(graph);
    PackTraversal {
        reachable: index.reachable(&graph.entrypoints),
        impact_paths: index.impact_paths(&graph.entrypoints),
    }
}
