use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Path;

use semantic_dsl_native::scan_semantic_blocks;
use serde_json::{Value, json};

use crate::semantic_check::{compare_semantic_text, relation_kind, valid_status};

#[cfg(all(any(unix, windows), feature = "native-only"))]
pub(crate) mod change_inspect;
#[cfg(any(
    all(unix, feature = "unix-change-update-proof"),
    all(windows, feature = "windows-mcp-change-update-proof")
))]
pub(crate) mod change_update;
#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-change-verify-preview"))
))]
pub(crate) mod change_verify_cli;
pub(crate) mod control_profile;
#[cfg(all(any(unix, windows), feature = "native-only"))]
pub(crate) mod format_cli;
#[cfg(all(
    feature = "native-only",
    any(
        all(test, any(unix, windows)),
        all(windows, feature = "windows-control-handoff-capture-proof")
    )
))]
mod handoff_capture_boundary;

#[cfg(all(
    feature = "native-only",
    any(
        all(unix, feature = "control-handoff-capture-cli-preview"),
        all(
            feature = "handoff-explain-preview",
            any(unix, all(windows, feature = "windows-handoff-explain-preview"))
        )
    )
))]
pub(crate) mod handoff_explain;
#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) mod indexing;
#[cfg(all(any(unix, windows), feature = "native-only"))]
pub(crate) mod init_cli;
pub(crate) mod refinement;
#[cfg(all(any(unix, windows), feature = "native-only"))]
pub(crate) mod render_cli;
pub(crate) mod source_tree;
pub(crate) mod trace;
pub(crate) mod verify;

#[derive(Default)]
pub(crate) struct Scope<'a> {
    pub change: Option<&'a str>,
    pub symbol: Option<&'a str>,
    pub claim: Option<&'a str>,
    pub limit: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Model {
    pub(crate) nodes: BTreeMap<String, Value>,
    pub(crate) changes: BTreeMap<String, Value>,
}

const GROUPS: [(&str, &str, &str, &str); 7] = [
    ("goal", "intentions", "Intentions", "◇"),
    ("invariant", "invariants", "Invariants", "□"),
    ("decision", "decisions", "Relevant decisions", "⊳"),
    ("assumption", "assumptions", "Active assumptions", "~"),
    ("evidence", "evidence", "Evidence obtained", "⊢"),
    ("unknown", "openUnknowns", "Open unknowns", "?"),
    (
        "invariant",
        "safetyConstraints",
        "Forbidden / safety constraints",
        "□",
    ),
];

pub(crate) fn run(args: &[OsString]) -> Option<String> {
    let [semantic, slice, options @ ..] = args else {
        return None;
    };
    if semantic != "semantic" || slice != "slice" {
        return None;
    }
    let mut scope = Scope::default();
    let mut format = None;
    let mut root = None;
    let mut pairs = options.chunks_exact(2);
    for pair in &mut pairs {
        let value = pair[1].to_str()?;
        if value.starts_with('-') || value.is_empty() {
            return None;
        }
        match pair[0].to_str()? {
            "--root" if root.is_none() => root = Some(Path::new(value)),
            "--format"
                if format.is_none() && matches!(value, "json" | "ascii" | "symbols" | "agent") =>
            {
                format = Some(value)
            }
            "--change" if scope.change.is_none() => scope.change = Some(value),
            "--symbol" if scope.symbol.is_none() => scope.symbol = Some(value),
            "--claim" if scope.claim.is_none() => scope.claim = Some(value),
            "--max-nodes" if scope.limit.is_none() => {
                let limit: u64 = value.parse().ok()?;
                if limit > 9_007_199_254_740_991 {
                    return None;
                }
                scope.limit = Some(limit);
            }
            _ => return None,
        }
    }
    if !pairs.remainder().is_empty()
        || (scope.change.is_none() && scope.symbol.is_none() && scope.claim.is_none())
    {
        return None;
    }
    let slice = compute(&load(root.unwrap_or(Path::new(".")))?, &scope);
    match format {
        Some("json") => serde_json::to_string_pretty(&slice).ok(),
        _ => Some(render(&slice, format != Some("ascii"))),
    }
}

pub(crate) fn mcp_max_nodes(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && (1.0..=9_007_199_254_740_991.0).contains(&number))
        .then_some(number as u64)
}

pub(crate) fn mcp_slice(root: &Path, arguments: &Value) -> Option<Value> {
    let scope = Scope {
        change: arguments["changeId"].as_str(),
        symbol: arguments["symbolRef"].as_str(),
        claim: arguments["claimRef"].as_str(),
        limit: arguments.get("maxNodes").and_then(mcp_max_nodes),
    };
    let observed = match ObservedModel::read(root) {
        Ok(model) => model,
        Err(error) => return error.report(),
    };
    let slice = compute(&observed.model, &scope);
    let capsule = render(&slice, true);
    observed
        .still_matches(root)
        .then(|| json!({"slice": slice, "capsule": capsule}))
}

#[derive(Debug)]
pub(crate) enum ModelError {
    Unsupported,
    InvalidActive,
}

impl ModelError {
    pub(crate) fn report(&self) -> Option<Value> {
        match self {
            Self::Unsupported => None,
            Self::InvalidActive => Some(json!({"readinessError":"CONFIG_INVALID"})),
        }
    }
}

pub(crate) struct ObservedModel {
    pub(crate) model: Model,
    inputs: source_tree::ModelInputs,
    active_change_id: Option<String>,
}

impl ObservedModel {
    pub(crate) fn read(root: &Path) -> Result<Self, ModelError> {
        let inputs = source_tree::capture(root).map_err(|error| match error {
            source_tree::CaptureError::Unsupported => ModelError::Unsupported,
            source_tree::CaptureError::InvalidActiveEntry => ModelError::InvalidActive,
        })?;
        let mut model = Model::default();
        for (file, source) in &inputs.versioned {
            load_document(&mut model, file, source).ok_or(ModelError::Unsupported)?;
        }
        if model
            .nodes
            .values()
            .chain(model.changes.values())
            .any(has_empty_link)
        {
            return Err(ModelError::Unsupported);
        }
        let active_change_id = if let Some(source) = &inputs.active {
            let declarations = parse_document("working/active-change.sem", source)
                .ok_or(ModelError::Unsupported)?;
            let [(true, change)] = declarations.as_slice() else {
                return Err(ModelError::InvalidActive);
            };
            if has_empty_link(change) {
                return Err(ModelError::InvalidActive);
            }
            let id = string(change, "id").to_owned();
            model.changes.insert(id.clone(), change.clone());
            Some(id)
        } else {
            None
        };
        Ok(Self {
            model,
            inputs,
            active_change_id,
        })
    }

    pub(crate) fn has_active_change(&self) -> bool {
        self.active_change_id.is_some()
    }

    pub(crate) fn active_change(&self) -> Option<&Value> {
        self.model.changes.get(self.active_change_id.as_ref()?)
    }

    pub(crate) fn still_matches(&self, root: &Path) -> bool {
        source_tree::capture(root).ok().as_ref() == Some(&self.inputs)
    }
}

fn load(root: &Path) -> Option<Model> {
    let mut model = Model::default();
    source_tree::visit(root, |file, source| load_document(&mut model, file, source))?;
    Some(model)
}

fn load_document(model: &mut Model, file: &str, source: &str) -> Option<()> {
    for (is_change, item) in parse_document(file, source)? {
        let id = string(&item, "id").to_owned();
        let collection = if is_change {
            &mut model.changes
        } else {
            &mut model.nodes
        };
        collection.insert(id, item);
    }
    Some(())
}

fn scanned_blocks(file: &str, source: &str) -> Option<Vec<Value>> {
    let lines: Vec<_> = source
        .replace("\r\n", "\n")
        .split('\n')
        .map(str::to_owned)
        .collect();
    let mut scanned = scan_semantic_blocks(&lines, file, &[]);
    if !scanned["diagnostics"].as_array()?.is_empty() {
        return None;
    }
    match scanned["blocks"].take() {
        Value::Array(blocks) => Some(blocks),
        _ => None,
    }
}

fn parse_document(file: &str, source: &str) -> Option<Vec<(bool, Value)>> {
    scanned_blocks(file, source)?
        .into_iter()
        .map(|block| Some((block["kind"] == "change", declaration(&block, file)?)))
        .collect()
}

fn has_empty_link(item: &Value) -> bool {
    values(item, "repositoryLinks").any(|link| string(link, "ref").is_empty())
}

fn declaration(block: &Value, file: &str) -> Option<Value> {
    let kind = block["kind"].as_str()?;
    let change = kind == "change";
    let id = block["id"].as_str()?;
    let mut statement = None;
    let mut status = None;
    let mut provenance = None;
    let mut links = Vec::new();
    let mut tags = Vec::new();
    let mut relations = Vec::new();
    let mut change_refs: [Vec<&str>; 4] = Default::default();
    for field in block["fields"].as_array()? {
        let key = field["key"].as_str()?;
        let value = field["value"].as_str()?;
        match key {
            "statement" | "rule" if statement.is_none() => statement = Some(value),
            "status"
                if status.is_none()
                    && if change {
                        matches!(
                            value,
                            "draft"
                                | "active"
                                | "verified"
                                | "partial"
                                | "blocked"
                                | "stale"
                                | "superseded"
                        )
                    } else {
                        valid_status(value)
                    } =>
            {
                status = Some(value)
            }
            "provenance"
                if provenance.is_none() && matches!(value, "author" | "agent" | "derived") =>
            {
                provenance = Some(value)
            }
            "link" | "file" => push_unique(&mut links, repository_link(key, value)),
            "tag" => push_unique(&mut tags, value),
            _ if change => {
                let index = match key {
                    "serves" => 0,
                    "preserves" => 1,
                    "requires" | "requires_evidence" => 2,
                    "unknown" => 3,
                    _ => return None,
                };
                push_unique(&mut change_refs[index], value);
            }
            _ => push_unique(
                &mut relations,
                json!({"kind":relation_kind(key)?,"to":value}),
            ),
        }
    }
    let statement = statement.filter(|statement| !statement.is_empty())?;
    let provenance = provenance.unwrap_or("author");
    let source_refs = json!([{"file": file, "line": block["headerLine"].as_u64()?}]);
    if change {
        let [serves, preserves, evidence, unknowns] = change_refs;
        Some(json!({
            "id":id, "statement":statement, "lifecycle":status.unwrap_or("draft"),
            "provenance":provenance, "sourceRefs":source_refs, "serves":serves,
            "preserves":preserves, "requiresEvidence":evidence,"openUnknowns":unknowns,
            "repositoryLinks":links, "tags":tags,
        }))
    } else {
        let status = status.unwrap_or(match kind {
            "assumption" => "assumed",
            "evidence" => "proposed",
            _ => "declared",
        });
        Some(json!({
            "id":id, "kind":kind,"statement":statement,"status":status,"provenance":provenance,
            "sourceRefs":source_refs, "repositoryLinks":links,"relations":relations,"tags":tags,
        }))
    }
}

fn push_unique<T: PartialEq>(values: &mut Vec<T>, value: T) {
    if !values.contains(&value) {
        values.push(value);
    }
}

fn repository_link(key: &str, value: &str) -> Value {
    let (kind, reference) = if key == "file" {
        ("file", value)
    } else if let Some(path) = value.strip_prefix("file:") {
        ("file", path)
    } else {
        const PREFIXES: [(&str, &str); 8] = [
            ("sym:", "symbol"),
            ("inv:", "invariant"),
            ("contract:", "contract"),
            ("cap:", "capability"),
            ("test:", "test"),
            ("mig:", "migration"),
            ("claim:", "claim"),
            ("ev:", "evidence"),
        ];
        (
            PREFIXES
                .iter()
                .find(|(prefix, _)| value.starts_with(prefix))
                .map_or("file", |(_, kind)| *kind),
            value,
        )
    };
    json!({"kind":kind,"ref":reference})
}

pub(crate) fn strings<'a>(item: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    values(item, key).filter_map(Value::as_str)
}

pub(crate) fn values<'a>(item: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    item[key].as_array().into_iter().flatten()
}

pub(crate) fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

fn sorted_unique<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut items: Vec<_> = items.into_iter().collect();
    items.sort_by(|left, right| compare_semantic_text(left, right));
    items.dedup();
    items
}

fn compute(model: &Model, scope: &Scope) -> Value {
    let limit = scope.limit.unwrap_or(60);
    let matching_ref = scope.symbol.or(scope.claim);
    let matching = model
        .nodes
        .values()
        .chain(model.changes.values())
        .filter(|item| {
            matching_ref.is_some_and(|reference| {
                values(item, "repositoryLinks").any(|link| link["ref"] == reference)
            })
        });
    let mut frontier = sorted_unique(
        scope
            .change
            .into_iter()
            .chain(matching.map(|item| string(item, "id"))),
    );
    let mut selected = BTreeSet::new();
    let mut truncated = false;
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for id in frontier {
            if selected.contains(id) {
                continue;
            }
            if selected.len() as u64 >= limit {
                truncated = true;
                continue;
            }
            if let Some(node) = model.nodes.get(id) {
                selected.insert(id);
                next.extend(values(node, "relations").map(|relation| string(relation, "to")));
            } else if let Some(change) = model.changes.get(id) {
                selected.insert(id);
                for key in ["serves", "preserves", "requiresEvidence", "openUnknowns"] {
                    next.extend(strings(change, key));
                }
            }
        }
        frontier = sorted_unique(next.into_iter().filter(|id| !selected.contains(id)));
    }

    let ordered = sorted_unique(selected);
    let nodes: Vec<_> = ordered
        .iter()
        .filter_map(|id| model.nodes.get(*id))
        .collect();
    let changes: Vec<_> = ordered
        .iter()
        .filter_map(|id| model.changes.get(*id))
        .collect();
    let mut links = Vec::new();
    for item in nodes.iter().chain(&changes) {
        for link in values(item, "repositoryLinks") {
            push_unique(&mut links, link);
        }
    }
    links.sort_by(|left, right| compare_semantic_text(string(left, "ref"), string(right, "ref")));
    let next_proofs = sorted_unique(
        changes
            .iter()
            .flat_map(|change| strings(change, "requiresEvidence"))
            .filter(|id| {
                !model.nodes.get(*id).is_some_and(|node| {
                    matches!(
                        string(node, "status"),
                        "tested" | "statically_verified" | "runtime_verified"
                    )
                })
            }),
    );
    let mut scope_json = json!({});
    for (key, value) in [
        ("changeId", scope.change),
        ("symbolRef", scope.symbol),
        ("claimRef", scope.claim),
    ] {
        if let Some(value) = value {
            scope_json[key] = json!(value);
        }
    }
    scope_json["maxNodes"] = json!(limit);
    let mut slice = json!({"scope":scope_json,"truncated":truncated});
    for (_, key, _, _) in GROUPS[..4].iter() {
        slice[key] = json!(group(&nodes, key));
    }
    slice["changes"] = json!(changes);
    slice["linkedRepository"] = json!(links);
    for (_, key, _, _) in GROUPS[4..].iter() {
        slice[key] = json!(group(&nodes, key));
    }
    slice["nextProofs"] = json!(next_proofs);
    slice
}

fn group<'a>(nodes: &[&'a Value], key: &str) -> Vec<&'a Value> {
    let kind = GROUPS
        .iter()
        .find_map(|(kind, name, _, _)| (*name == key).then_some(*kind));
    nodes
        .iter()
        .copied()
        .filter(|node| {
            node["kind"].as_str() == kind
                && (key != "safetyConstraints"
                    || strings(node, "tags").any(|tag| matches!(tag, "critical" | "security")))
        })
        .collect()
}

fn render(slice: &Value, symbols: bool) -> String {
    let scope = &slice["scope"];
    let mut parts: Vec<_> = [
        ("changeId", "change"),
        ("symbolRef", "symbol"),
        ("claimRef", "claim"),
    ]
    .into_iter()
    .filter_map(|(key, label)| scope[key].as_str().map(|value| format!("{label}={value}")))
    .collect();
    parts.push(format!("maxNodes={}", scope["maxNodes"]));
    let truncated = if slice["truncated"] == true {
        "yes"
    } else {
        "no"
    };
    let mut out = vec![
        format!(
            "# Semantic slice — scope: {}  (truncated: {truncated})",
            parts.join(", ")
        ),
        String::new(),
    ];
    for (_, key, title, glyph) in GROUPS[..4].iter() {
        section(
            &mut out,
            title,
            values(slice, key).map(|node| bullet(node, symbols.then_some(*glyph))),
        );
    }
    section(
        &mut out,
        "Change contracts",
        values(slice, "changes").map(|change| {
            format!(
                "  - {}{} — {} [{}]",
                if symbols { "Δ " } else { "" },
                string(change, "id"),
                string(change, "statement"),
                string(change, "lifecycle")
            )
        }),
    );
    section(
        &mut out,
        "Linked symbols & claims",
        values(slice, "linkedRepository")
            .map(|link| format!("  - {} {}", string(link, "kind"), render_link(link))),
    );
    for (_, key, title, glyph) in GROUPS[4..].iter() {
        section(
            &mut out,
            title,
            values(slice, key).map(|node| bullet(node, symbols.then_some(*glyph))),
        );
    }
    section(
        &mut out,
        "Next expected proofs",
        strings(slice, "nextProofs").map(|id| format!("  - {id}")),
    );
    out.join("\n")
}

fn section(out: &mut Vec<String>, title: &str, mut lines: impl Iterator<Item = String>) {
    out.push(format!("## {title}"));
    out.push(lines.next().unwrap_or_else(|| "  (none)".to_owned()));
    out.extend(lines);
}

fn bullet(node: &Value, glyph: Option<&str>) -> String {
    let glyph = glyph.map_or_else(String::new, |glyph| format!("{glyph} "));
    let links: Vec<_> = values(node, "repositoryLinks").map(render_link).collect();
    let links = if links.is_empty() {
        String::new()
    } else {
        format!("  (links: {})", links.join(", "))
    };
    format!(
        "  - {glyph}{} — {} [{}]{links}",
        string(node, "id"),
        string(node, "statement"),
        string(node, "status")
    )
}

fn render_link(link: &Value) -> String {
    let reference = string(link, "ref");
    if link["kind"] == "file" {
        format!("file:{reference}")
    } else {
        reference.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_model_detects_edits_to_the_active_and_shadowed_contracts() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let semantic = root.join(".semctx/semantic");
        let working = root.join(".semctx/working");
        std::fs::create_dir_all(&semantic)?;
        std::fs::create_dir_all(&working)?;
        let versioned = semantic.join("contract.sem");
        let active = working.join("active-change.sem");
        let contract =
            |statement| format!("change change.fixture.account\n  statement: {statement}\n");
        std::fs::write(&versioned, contract("Versioned contract"))?;
        std::fs::write(&active, contract("Local contract"))?;
        let captured = ObservedModel::read(&root).ok().unwrap();
        assert_eq!(
            captured.model.changes["change.fixture.account"]["statement"],
            "Local contract"
        );
        assert!(captured.still_matches(&root));
        std::fs::write(&versioned, contract("Edited versioned contract"))?;
        assert!(!captured.still_matches(&root));
        let captured = ObservedModel::read(&root).ok().unwrap();
        std::fs::remove_file(&active)?;
        assert!(!captured.still_matches(&root));
        Ok(())
    }

    #[test]
    fn mcp_node_cap_accepts_integral_json_number_spellings() {
        for input in ["1", "1.0", "1e0"] {
            assert_eq!(
                mcp_max_nodes(&serde_json::from_str(input).unwrap()),
                Some(1)
            );
        }
        assert_eq!(
            mcp_max_nodes(&serde_json::from_str("9007199254740991").unwrap()),
            Some(9_007_199_254_740_991)
        );
        for input in [
            "0",
            "1.25",
            "-1",
            "9007199254740992",
            "1e100",
            "null",
            r#""1""#,
        ] {
            assert_eq!(mcp_max_nodes(&serde_json::from_str(input).unwrap()), None);
        }
    }
}

#[cfg(all(
    feature = "native-only",
    any(
        all(
            unix,
            any(
                feature = "control-handoff-capture-cli-preview",
                all(feature = "handoff-explain-preview", feature = "resume-v2-preview")
            )
        ),
        all(windows, feature = "windows-resume-v2-read-proof")
    )
))]
pub(crate) mod resume_v2;
