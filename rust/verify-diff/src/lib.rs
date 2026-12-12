#![forbid(unsafe_code)]

mod general;
mod patch;

pub use general::{DiffVerification, NodeRangeSide, compute_diff, compute_range_base};

use semctx_co_change::CoChange;
pub use semctx_observed_diff::DiffHunk;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

#[derive(Debug)]
pub enum VerifyDiffError {
    UnsupportedPatch,
    MalformedProvidedPatch,
    UnsupportedConfig,
    UnsupportedFacts,
    InvalidFacts(serde_json::Error),
}

impl fmt::Display for VerifyDiffError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPatch => {
                formatter.write_str("patch outside ordinary legacy text diff scope")
            }
            Self::MalformedProvidedPatch => {
                formatter.write_str("provided diff has no file content")
            }
            Self::UnsupportedConfig => {
                formatter.write_str("configured rules outside legacy verification scope")
            }
            Self::UnsupportedFacts => {
                formatter.write_str("repository facts outside verified Python replacement scope")
            }
            Self::InvalidFacts(error) => write!(formatter, "invalid repository facts: {error}"),
        }
    }
}

impl std::error::Error for VerifyDiffError {}

#[derive(Deserialize)]
struct Facts<'a> {
    #[serde(borrow)]
    graph: Graph<'a>,
    #[serde(borrow)]
    claims: Vec<Claim<'a>>,
}

#[derive(Deserialize)]
struct Graph<'a> {
    #[serde(borrow)]
    nodes: Vec<Node<'a>>,
    #[serde(borrow)]
    edges: Vec<Edge<'a>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node<'a> {
    id: &'a str,
    kind: &'a str,
    name: &'a str,
    file_path: Option<&'a str>,
    exported: Option<bool>,
    #[serde(borrow)]
    tags: Vec<&'a str>,
    evidence: Vec<Line>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    start_line: Option<u32>,
    end_line: Option<u32>,
}

#[derive(Deserialize)]
struct Edge<'a> {
    kind: &'a str,
    from: &'a str,
    to: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Claim<'a> {
    id: &'a str,
    kind: &'a str,
    statement: &'a str,
    verification_status: &'a str,
    #[serde(borrow)]
    subject_node_ids: Vec<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config<'a> {
    version: u8,
    #[serde(borrow)]
    blocking_rules: Vec<Rule<'a>>,
}

#[derive(Deserialize)]
struct Rule<'a> {
    when: &'a str,
    severity: Severity,
    tier: Option<Tier>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Severity {
    Warn,
    Block,
}

#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Tier {
    Advisory,
    Strict,
}

impl Rule<'_> {
    fn tier(&self) -> Tier {
        self.tier.unwrap_or(match self.severity {
            Severity::Warn => Tier::Advisory,
            Severity::Block => Tier::Strict,
        })
    }
}

impl Node<'_> {
    fn range(&self) -> Option<(u32, u32)> {
        let start = self
            .evidence
            .iter()
            .filter_map(|line| line.start_line)
            .min()?;
        let end = self
            .evidence
            .iter()
            .filter_map(|line| line.end_line.or(line.start_line))
            .max()
            .unwrap_or(start);
        Some((start, end))
    }

    fn location(&self) -> Option<Value> {
        let file = self.file_path?;
        Some(match self.range() {
            Some((line, _)) => json!({"file": file, "line": line}),
            None => json!({"file": file}),
        })
    }

    fn symbol(&self) -> Value {
        let mut symbol = json!({"id": self.id, "name": self.name, "kind": self.kind});
        if let Some(file) = self.file_path {
            symbol["file"] = json!(file);
        }
        symbol
    }
}

impl Claim<'_> {
    fn report(&self) -> Value {
        json!({"statement": self.statement, "kind": self.kind, "verificationStatus": self.verification_status})
    }
}

struct Index<'a> {
    nodes: HashMap<&'a str, &'a Node<'a>>,
    outgoing: HashMap<(&'a str, &'a str), Vec<&'a str>>,
    incoming: HashMap<(&'a str, &'a str), Vec<&'a str>>,
}

impl<'a> Index<'a> {
    fn new(graph: &'a Graph<'a>) -> Self {
        let mut index = Self {
            nodes: graph.nodes.iter().map(|node| (node.id, node)).collect(),
            outgoing: HashMap::new(),
            incoming: HashMap::new(),
        };
        for edge in &graph.edges {
            index
                .outgoing
                .entry((edge.from, edge.kind))
                .or_default()
                .push(edge.to);
            index
                .incoming
                .entry((edge.to, edge.kind))
                .or_default()
                .push(edge.from);
        }
        index
    }

    fn out(&self, id: &'a str, kind: &'static str) -> &[&'a str] {
        self.outgoing.get(&(id, kind)).map_or(&[], Vec::as_slice)
    }

    fn incoming(&self, id: &'a str, kind: &'static str) -> &[&'a str] {
        self.incoming.get(&(id, kind)).map_or(&[], Vec::as_slice)
    }

    fn consumers(&self, node: &Node<'a>) -> Vec<&Node<'_>> {
        let importer_ids = self
            .incoming(node.id, "declares")
            .iter()
            .flat_map(|module| self.incoming(module, "imports"));
        let ids: HashSet<_> = self
            .incoming(node.id, "calls")
            .iter()
            .chain(importer_ids)
            .copied()
            .filter(|id| *id != node.id)
            .collect();
        sorted_nodes(ids.into_iter().filter_map(|id| self.nodes.get(id).copied()))
    }
}

fn sorted_nodes<'a>(nodes: impl Iterator<Item = &'a Node<'a>>) -> Vec<&'a Node<'a>> {
    let mut nodes: Vec<_> = nodes.collect();
    nodes.sort_by(|left, right| left.id.encode_utf16().cmp(right.id.encode_utf16()));
    nodes
}

fn touches(hunk: &DiffHunk, (start, end): (u32, u32), source: Source<'_>) -> bool {
    let coordinate = match source {
        Source::WorkingTree
        | Source::Provided { .. }
        | Source::PythonReplacement { .. }
        | Source::PythonWorkspaceReplacement => hunk.old,
        Source::General(NodeRangeSide::Old) => hunk.old,
        Source::AdditiveRange | Source::General(NodeRangeSide::New) => hunk.new,
    };
    if coordinate.lines == 0 {
        return coordinate.start >= start && coordinate.start < end;
    }
    coordinate.start <= end
        && u64::from(coordinate.start) + u64::from(coordinate.lines) > u64::from(start)
}

const SYMBOL_KINDS: &[&str] = &["function", "class", "interface", "type", "enum"];

fn candidate(node: &Node<'_>, files: &BTreeMap<&str, Vec<DiffHunk>>) -> bool {
    (SYMBOL_KINDS.contains(&node.kind)
        || matches!(node.kind, "module" | "test" | "document" | "migration"))
        && node.file_path.is_some_and(|path| files.contains_key(path))
}

fn finding_prefix(when: &str) -> Option<&'static str> {
    match when {
        "invariant_touched_without_test" => {
            Some("invariant-constrained code changed without a covering test")
        }
        "critical_contract_changed_without_test" => {
            Some("critical exported contract changed without a covering test")
        }
        "contract_changed_without_test" => {
            Some("exported contract changed without a covering test")
        }
        "security_surface_without_verification" => {
            Some("security surface changed without verification")
        }
        _ => None,
    }
}

fn matches_rule<'a>(when: &str, node: &Node<'a>, index: &Index<'a>) -> bool {
    let exported_contract =
        matches!(node.kind, "type" | "interface") && node.exported == Some(true);
    let critical = node
        .tags
        .iter()
        .any(|tag| matches!(*tag, "critical" | "security"));
    match when {
        "invariant_touched_without_test" => !index.out(node.id, "constrained_by").is_empty(),
        "critical_contract_changed_without_test" => exported_contract && critical,
        "contract_changed_without_test" => exported_contract && !critical,
        "security_surface_without_verification" => {
            node.tags.contains(&"security")
                || index.out(node.id, "related_to").iter().any(|id| {
                    index
                        .nodes
                        .get(id)
                        .is_some_and(|related| related.tags.contains(&"security"))
                })
        }
        _ => false,
    }
}

pub struct LegacyVerification {
    pub report: Value,
    pub impacted_nodes: usize,
}

pub fn verify_legacy_diff(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<Value, VerifyDiffError> {
    Ok(compute_legacy_diff(patch, rows, config, co_changes)?.report)
}

pub fn compute_legacy_diff(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_legacy(
        patch,
        rows,
        config,
        co_changes,
        Source::WorkingTree,
        ConfigScope::Legacy,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProvidedPathCoverage {
    Excluded,
    Partial,
}

pub fn compute_provided_globs_v2_diff(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    mut coverage: impl FnMut(&str) -> Option<ProvidedPathCoverage>,
) -> Result<Value, VerifyDiffError> {
    if config["selectionMode"] != "globs-v1" || config.get("analysisProfile").is_some() {
        return Err(VerifyDiffError::UnsupportedConfig);
    }
    let files = patch::provided_modified_files(patch)?;
    let mut partial = Vec::new();
    for path in files.keys().copied() {
        match coverage(path).ok_or(VerifyDiffError::UnsupportedPatch)? {
            ProvidedPathCoverage::Excluded => (),
            ProvidedPathCoverage::Partial => partial.push(path),
        }
    }
    Ok(compute_verification(
        || Ok((files, HashSet::new())),
        rows,
        config,
        &[],
        Source::Provided { partial: &partial },
        ConfigScope::GlobsV2,
        None,
    )?
    .report)
}

pub fn compute_globs_v2_clean_diff(
    patch: &[u8],
    rows: &Value,
    config: &Value,
) -> Result<Value, VerifyDiffError> {
    if !patch.is_empty() {
        return Err(VerifyDiffError::UnsupportedPatch);
    }
    if config["selectionMode"] != "globs-v1" || config.get("analysisProfile").is_some() {
        return Err(VerifyDiffError::UnsupportedConfig);
    }
    Ok(compute_legacy(
        patch,
        rows,
        config,
        &[],
        Source::WorkingTree,
        ConfigScope::GlobsV2,
    )?
    .report)
}

pub fn compute_stale_sql_v2_replacement(
    patch: &[u8],
    selected_path: &str,
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
    unbound_diagnostic: &str,
) -> Result<Value, VerifyDiffError> {
    validate_sql_v2_replacement(patch, selected_path, config)?;
    Ok(compute_legacy(
        patch,
        rows,
        config,
        co_changes,
        Source::WorkingTree,
        ConfigScope::StaleVerifiedSqlV2(unbound_diagnostic),
    )?
    .report)
}

pub fn compute_rebuilt_sql_v2_replacement(
    patch: &[u8],
    selected_path: &str,
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<Value, VerifyDiffError> {
    validate_sql_v2_replacement(patch, selected_path, config)?;
    Ok(compute_legacy(
        patch,
        rows,
        config,
        co_changes,
        Source::WorkingTree,
        ConfigScope::VerifiedSqlV2,
    )?
    .report)
}

fn validate_sql_v2_replacement(
    patch: &[u8],
    selected_path: &str,
    config: &Value,
) -> Result<(), VerifyDiffError> {
    let files = patch::modified_files(patch)?;
    let Some((path, hunks)) = files.first_key_value() else {
        return Err(VerifyDiffError::UnsupportedPatch);
    };
    if files.len() != 1
        || *path != selected_path
        || !path.ends_with(".sql")
        || hunks.len() != 1
        || hunks[0].old.lines != 1
        || hunks[0].new.lines != 1
        || hunks[0].old.start != hunks[0].new.start
    {
        return Err(VerifyDiffError::UnsupportedPatch);
    }
    if config["selectionMode"] != "globs-v1"
        || config.get("analysisProfile").is_some()
        || config["languages"]
            != json!({"typescript":"off","python":"off","markdown":"off","sql":"on"})
    {
        return Err(VerifyDiffError::UnsupportedConfig);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source<'a> {
    WorkingTree,
    General(NodeRangeSide),
    Provided {
        partial: &'a [&'a str],
    },
    PythonReplacement {
        scope: PythonReplacementScope,
        retained_patch: Option<&'a [u8]>,
    },
    AdditiveRange,
    PythonWorkspaceReplacement,
}

pub fn compute_legacy_additive_range(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_legacy(
        patch,
        rows,
        config,
        co_changes,
        Source::AdditiveRange,
        ConfigScope::Legacy,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfigScope<'a> {
    General,
    GlobsV2,
    Legacy,
    VerifiedPython,
    VerifiedSqlV2,
    StaleVerifiedPython(&'a str),
    StaleVerifiedSqlV2(&'a str),
}

pub fn compute_stale_python_replacement(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
    unbound_diagnostic: &str,
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_legacy(
        patch,
        rows,
        config,
        co_changes,
        Source::PythonReplacement {
            scope: PythonReplacementScope::SingleHunk,
            retained_patch: None,
        },
        ConfigScope::StaleVerifiedPython(unbound_diagnostic),
    )
}

pub fn compute_stale_python_workspace_replacement(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
    unbound_diagnostic: &str,
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_legacy(
        patch,
        rows,
        config,
        co_changes,
        Source::PythonWorkspaceReplacement,
        ConfigScope::StaleVerifiedPython(unbound_diagnostic),
    )
}

pub fn compute_verified_python_diff(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_legacy(
        patch,
        rows,
        config,
        co_changes,
        Source::AdditiveRange,
        ConfigScope::VerifiedPython,
    )
}

pub fn compute_verified_python_replacement(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_python_replacement(
        patch,
        rows,
        config,
        co_changes,
        PythonReplacementScope::SingleHunk,
        None,
    )
}

pub fn compute_recovered_python_replacements(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_python_replacement(
        patch,
        rows,
        config,
        co_changes,
        PythonReplacementScope::Recovery,
        None,
    )
}

pub fn compute_verified_python_replacements(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_python_replacement(
        patch,
        rows,
        config,
        co_changes,
        PythonReplacementScope::ReadOnly,
        None,
    )
}

pub fn compute_verified_python_staged_subset(
    patch: &[u8],
    retained_patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_python_replacement(
        patch,
        rows,
        config,
        co_changes,
        PythonReplacementScope::ReadOnly,
        Some(retained_patch),
    )
}

fn compute_python_replacement(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
    scope: PythonReplacementScope,
    retained_patch: Option<&[u8]>,
) -> Result<LegacyVerification, VerifyDiffError> {
    require_python_replacement_config(config)?;
    compute_legacy(
        patch,
        rows,
        config,
        co_changes,
        Source::PythonReplacement {
            scope,
            retained_patch,
        },
        ConfigScope::VerifiedPython,
    )
}

pub fn compute_verified_python_workspace_replacement(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
) -> Result<LegacyVerification, VerifyDiffError> {
    require_python_replacement_config(config)?;
    compute_legacy(
        patch,
        rows,
        config,
        co_changes,
        Source::PythonWorkspaceReplacement,
        ConfigScope::VerifiedPython,
    )
}

fn require_python_replacement_config(config: &Value) -> Result<(), VerifyDiffError> {
    if config["selectionMode"] != "globs-v1"
        || config["languages"] != json!({"python": "on"})
        || config["include"] != json!(["**/*.py"])
        || config["exclude"] != json!([])
        || config["semanticProvider"] != "none"
        || config.get("analysisProfile").is_some()
    {
        return Err(VerifyDiffError::UnsupportedConfig);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PythonReplacementScope {
    SingleHunk,
    Recovery,
    ReadOnly,
}

pub fn python_replacement_paths<'a>(
    files: &BTreeMap<&'a str, Vec<DiffHunk>>,
    scope: PythonReplacementScope,
) -> Result<Vec<&'a str>, VerifyDiffError> {
    if !matches!(files.len(), 1 | 2)
        || scope == PythonReplacementScope::SingleHunk && files.len() != 1
        || files.iter().any(|(path, hunks)| {
            !path.ends_with(".py")
                || hunks.is_empty()
                || (scope != PythonReplacementScope::ReadOnly || files.len() == 2)
                    && hunks.len() != 1
                || hunks
                    .iter()
                    .any(|hunk| hunk.old.lines == 0 || hunk.new.lines == 0)
        })
    {
        return Err(VerifyDiffError::UnsupportedPatch);
    }
    Ok(files.keys().copied().collect())
}

fn validate_python_replacement(
    paths: &[&str],
    facts: &Facts<'_>,
    index: &Index<'_>,
) -> Result<(), VerifyDiffError> {
    if !facts.claims.is_empty()
        || index.nodes.len() < 3
        || index.nodes.len() != facts.graph.nodes.len()
    {
        return Err(VerifyDiffError::UnsupportedFacts);
    }
    let mut modules = HashMap::new();
    for &path in paths {
        let module = format!("mod:{path}");
        let filesystem_module = index
            .nodes
            .get(module.as_str())
            .ok_or(VerifyDiffError::UnsupportedFacts)?;
        if filesystem_module.kind != "module"
            || filesystem_module.name != path.rsplit('/').next().unwrap_or(path)
        {
            return Err(VerifyDiffError::UnsupportedFacts);
        }
        modules.insert(filesystem_module.id, path);
    }
    let mut functions = HashSet::new();
    let mut repository = None;
    for node in &facts.graph.nodes {
        if node.exported.is_some() || !node.tags.is_empty() {
            return Err(VerifyDiffError::UnsupportedFacts);
        }
        match node.kind {
            "repository"
                if repository.is_none()
                    && node.id.starts_with("repo:")
                    && node.file_path.is_none()
                    && node.evidence.is_empty() =>
            {
                repository = Some(node.id)
            }
            "module"
                if modules
                    .get(node.id)
                    .is_some_and(|path| node.file_path == Some(path))
                    && node.range().is_none() => {}
            "function"
                if node.file_path.is_some_and(|path| {
                    paths.contains(&path) && node.id == format!("sym:function:{path}:{}", node.name)
                }) && !node.name.is_empty()
                    && node
                        .range()
                        .is_some_and(|(start, end)| start > 0 && end >= start) =>
            {
                functions.insert(node.id);
            }
            _ => return Err(VerifyDiffError::UnsupportedFacts),
        }
    }
    let repository = repository.ok_or(VerifyDiffError::UnsupportedFacts)?;
    let mut owned_modules = HashSet::new();
    let mut declaring_modules = HashSet::new();
    for edge in &facts.graph.edges {
        let path = modules
            .get(edge.from)
            .ok_or(VerifyDiffError::UnsupportedFacts)?;
        match edge.kind {
            "belongs_to" if edge.to == repository && owned_modules.insert(edge.from) => (),
            "declares"
                if functions.remove(edge.to)
                    && index
                        .nodes
                        .get(edge.to)
                        .is_some_and(|node| node.file_path == Some(path)) =>
            {
                declaring_modules.insert(edge.from);
            }
            _ => return Err(VerifyDiffError::UnsupportedFacts),
        }
    }
    if !functions.is_empty()
        || owned_modules.len() != modules.len()
        || declaring_modules.len() != modules.len()
    {
        return Err(VerifyDiffError::UnsupportedFacts);
    }
    Ok(())
}

fn validate_python_workspace_replacement(
    path: &str,
    facts: &Facts<'_>,
    index: &Index<'_>,
) -> Result<(), VerifyDiffError> {
    let bad = || VerifyDiffError::UnsupportedFacts;
    if !facts.claims.is_empty() || index.nodes.len() != facts.graph.nodes.len() {
        return Err(bad());
    }

    let mut repo = None;
    let mut module_paths = HashSet::new();
    let mut owned = HashSet::new();
    let mut symbols = HashSet::new();
    for node in &facts.graph.nodes {
        if node.exported.is_some() || !node.tags.is_empty() {
            return Err(bad());
        }
        if node.kind == "repository" {
            if repo.replace(node.id).is_some()
                || !node.id.starts_with("repo:")
                || node.file_path.is_some()
                || !node.evidence.is_empty()
            {
                return Err(bad());
            }
            continue;
        }
        let file = node
            .file_path
            .filter(|file| file.ends_with(".py"))
            .ok_or_else(bad)?;
        match node.kind {
            "module" | "test" => {
                let prefix = if node.kind == "module" { "mod" } else { "test" };
                if !module_paths.insert(file)
                    || node.id != format!("{prefix}:{file}")
                    || node.name != file.rsplit('/').next().ok_or_else(bad)?
                    || node.range().is_some()
                {
                    return Err(bad());
                }
                owned.insert(node.id);
            }
            "function" | "class" => {
                let qualified = node
                    .id
                    .strip_prefix(&format!("sym:{}:{file}:", node.kind))
                    .ok_or_else(bad)?;
                let qualified = match qualified.split_once('#') {
                    None => qualified,
                    Some((name, ordinal))
                        if !ordinal.starts_with('0')
                            && ordinal.bytes().all(|byte| byte.is_ascii_digit())
                            && ordinal.parse::<u32>().is_ok_and(|value| value > 0) =>
                    {
                        name
                    }
                    _ => return Err(bad()),
                };
                if qualified.split('.').any(str::is_empty)
                    || qualified.rsplit('.').next() != Some(node.name)
                    || !node
                        .range()
                        .is_some_and(|(start, end)| start > 0 && end >= start)
                {
                    return Err(bad());
                }
                symbols.insert(node.id);
            }
            _ => return Err(bad()),
        }
    }
    let repo = repo.ok_or_else(bad)?;
    let changed = format!("mod:{path}");
    if !owned.contains(changed.as_str()) {
        return Err(bad());
    }

    let mut imports = HashSet::new();
    for edge in &facts.graph.edges {
        let from = index.nodes.get(edge.from).ok_or_else(bad)?;
        match edge.kind {
            "belongs_to" if edge.to == repo && owned.remove(edge.from) => {}
            "declares"
                if matches!(from.kind, "module" | "test")
                    && symbols.remove(edge.to)
                    && index.nodes[edge.to].file_path == from.file_path => {}
            "imports"
                if from.kind == "module"
                    && index
                        .nodes
                        .get(edge.to)
                        .is_some_and(|to| to.kind == "module")
                    && imports.insert((edge.from, edge.to)) => {}
            _ => return Err(bad()),
        }
    }
    if !owned.is_empty() || !symbols.is_empty() {
        return Err(bad());
    }
    Ok(())
}

fn compute_legacy(
    patch: &[u8],
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
    source: Source<'_>,
    config_scope: ConfigScope<'_>,
) -> Result<LegacyVerification, VerifyDiffError> {
    compute_verification(
        || patch::modified_files(patch).map(|files| (files, HashSet::new())),
        rows,
        config,
        co_changes,
        source,
        config_scope,
        None,
    )
}

fn compute_verification<'a>(
    modified_files: impl FnOnce()
        -> Result<(patch::ModifiedFiles<'a>, HashSet<&'a str>), VerifyDiffError>,
    rows: &Value,
    config: &Value,
    co_changes: &[CoChange],
    source: Source<'_>,
    config_scope: ConfigScope<'_>,
    head: Option<&general::HeadCoverage<'_>>,
) -> Result<LegacyVerification, VerifyDiffError> {
    let config = Config::deserialize(config).map_err(|_| VerifyDiffError::UnsupportedConfig)?;
    let valid_config = match config_scope {
        ConfigScope::General => matches!(config.version, 1 | 2),
        ConfigScope::Legacy => config.version == 1,
        ConfigScope::GlobsV2 | ConfigScope::VerifiedSqlV2 | ConfigScope::StaleVerifiedSqlV2(_) => {
            config.version == 2
        }
        ConfigScope::VerifiedPython | ConfigScope::StaleVerifiedPython(_) => {
            config.version == 2 && config.blocking_rules.is_empty()
        }
    };
    if !valid_config
        || config.blocking_rules.iter().any(|rule| {
            finding_prefix(rule.when).is_none()
                && !matches!(
                    rule.when,
                    "contradiction_unresolved"
                        | "analysis_scope_incomplete"
                        | "index_binding_stale"
                )
        })
    {
        return Err(VerifyDiffError::UnsupportedConfig);
    }
    let (files, whole_files) = modified_files()?;
    if source == Source::AdditiveRange && files.values().flatten().any(|hunk| hunk.old.lines != 0) {
        return Err(VerifyDiffError::UnsupportedPatch);
    }
    let facts = Facts::deserialize(rows).map_err(VerifyDiffError::InvalidFacts)?;
    let index = Index::new(&facts.graph);
    if let Source::PythonReplacement {
        scope,
        retained_patch,
    } = source
    {
        let paths = python_replacement_paths(&files, scope)?;
        if let Some(retained_patch) = retained_patch {
            let retained = patch::modified_files(retained_patch)?;
            let retained_paths = python_replacement_paths(&retained, scope)?;
            if paths.len() != 1
                || retained_paths.len() != 2
                || files
                    .iter()
                    .any(|(path, hunks)| retained.get(path) != Some(hunks))
            {
                return Err(VerifyDiffError::UnsupportedPatch);
            }
            validate_python_replacement(&retained_paths, &facts, &index)?;
        } else {
            validate_python_replacement(&paths, &facts, &index)?;
        }
    }
    if source == Source::PythonWorkspaceReplacement {
        let paths = python_replacement_paths(&files, PythonReplacementScope::SingleHunk)?;
        let hunk = &files[paths[0]][0];
        if hunk.old.lines != 1 || hunk.new.lines != 1 || hunk.old.start != hunk.new.start {
            return Err(VerifyDiffError::UnsupportedPatch);
        }
        validate_python_workspace_replacement(paths[0], &facts, &index)?;
    }
    let candidates: Vec<_> = facts
        .graph
        .nodes
        .iter()
        .filter(|node| candidate(node, &files))
        .collect();
    let mut guard_only = HashSet::new();
    let impacted_nodes = sorted_nodes(candidates.iter().copied().filter(|node| {
        let touched = node
            .file_path
            .is_some_and(|path| whole_files.contains(path))
            || node.range().is_none_or(|range| {
                node.file_path
                    .and_then(|path| files.get(path))
                    .is_some_and(|hunks| hunks.iter().any(|hunk| touches(hunk, range, source)))
            });
        if touched {
            return true;
        }
        // A metadata-only edit may drop one protection and preserve another.
        if head.is_some_and(|coverage| {
            config
                .blocking_rules
                .iter()
                .any(|rule| coverage.lost(rule.when, node, &index))
        }) {
            guard_only.insert(node.id);
            return true;
        }
        false
    }));
    let impacted_ids: HashSet<_> = impacted_nodes.iter().map(|node| node.id).collect();
    let mut impacted_claims: Vec<_> = facts
        .claims
        .iter()
        .filter(|claim| {
            claim
                .subject_node_ids
                .iter()
                .any(|id| impacted_ids.contains(id))
        })
        .collect();
    impacted_claims.sort_by(|left, right| left.id.encode_utf16().cmp(right.id.encode_utf16()));
    let invariant_claims: Vec<_> = impacted_claims
        .iter()
        .copied()
        .filter(|claim| claim.kind == "invariant")
        .collect();
    let conflicts: Vec<_> = impacted_claims
        .iter()
        .copied()
        .filter(|claim| matches!(claim.verification_status, "deprecated" | "contradicted"))
        .collect();
    let test_ids: HashSet<_> = candidates
        .iter()
        .flat_map(|node| index.out(node.id, "tested_by"))
        .collect();
    let tests = sorted_nodes(
        test_ids
            .into_iter()
            .filter_map(|id| index.nodes.get(id).copied())
            .filter(|node| node.kind == "test"),
    );
    let untested: Vec<_> = impacted_nodes
        .iter()
        .copied()
        .filter(|node| match head {
            Some(coverage) => !coverage.tested(node, &index),
            None => index.out(node.id, "tested_by").is_empty(),
        })
        .collect();
    let (mut findings, mut block_count, mut warn_count) = findings(
        &config.blocking_rules,
        &index,
        &impacted_nodes,
        &untested,
        conflicts.len(),
        head,
        &guard_only,
    );
    let mut unknowns = match head {
        Some(coverage) => untested
            .iter()
            .filter_map(|node| coverage.removed_invariants(node, &index))
            .collect(),
        None => unknowns(files.is_empty(), &invariant_claims, &untested, &index),
    };
    let head = if matches!(source, Source::Provided { .. }) {
        findings.push(json!({
            "rule": "index_binding_stale", "tier": "strict", "severity": "block",
            "message": "impact was computed against an index bound to a different source state: SOURCE_IDENTITY_ABSENT",
            "nodeIds": [], "locations": [],
        }));
        unknowns.push("No impact conclusion holds while the index binding is broken (SOURCE_IDENTITY_ABSENT). Re-run `semctx index`, then verify again.".to_owned());
        block_count += 1;
        "(provided)"
    } else {
        "HEAD"
    };
    let partial = match source {
        Source::Provided { partial } => partial.to_vec(),
        _ if matches!(
            config_scope,
            ConfigScope::VerifiedPython | ConfigScope::VerifiedSqlV2
        ) =>
        {
            files.keys().copied().collect()
        }
        _ => Vec::new(),
    };
    if !partial.is_empty() {
        let paths = partial.join(", ");
        let nodes = impacted_nodes
            .iter()
            .filter(|node| node.file_path.is_some_and(|path| partial.contains(&path)));
        findings.push(json!({
            "rule": "analysis_scope_incomplete", "tier": "advisory", "severity": "warn",
            "message": format!("Plane-A analysis is partial for negative impact/test conclusions: {paths}"),
            "nodeIds": nodes.clone().map(|node| node.id).collect::<Vec<_>>(),
            "locations": nodes.filter_map(|node| node.location()).collect::<Vec<_>>(),
        }));
        unknowns.push(format!("No complete negative reference, dependency, test-link, or impact conclusion is available for: {paths}."));
        warn_count += 1;
    }
    if let ConfigScope::StaleVerifiedPython(unbound) | ConfigScope::StaleVerifiedSqlV2(unbound) =
        config_scope
    {
        let paths = files.keys().copied().collect::<Vec<_>>().join(", ");
        let nodes = impacted_nodes
            .iter()
            .filter(|node| node.file_path.is_some_and(|path| files.contains_key(path)));
        findings.push(json!({
            "rule": "analysis_scope_incomplete", "tier": "strict", "severity": "block",
            "message": format!("selected changed scope lacks a current admissible analyzer: {paths}"),
            "nodeIds": nodes.clone().map(|node| node.id).collect::<Vec<_>>(),
            "locations": nodes.filter_map(|node| node.location()).collect::<Vec<_>>(),
        }));
        unknowns.push(unbound.to_owned());
        unknowns.push(format!("Analysis is insufficient for selected changed scope: {paths}. Re-index after resolving disabled, unsupported, failed, stale, or invalid binding state."));
        block_count += 1;
    }
    let consumers: Vec<_> = impacted_nodes.iter().filter(|node| node.exported == Some(true)).filter_map(|node| {
        let consumers = index.consumers(node);
        (!consumers.is_empty()).then(|| json!({"symbol":node.symbol(),"consumers":consumers.iter().map(|consumer| consumer.symbol()).collect::<Vec<_>>()}))
    }).collect();
    let verdict = if block_count > 0 {
        "BLOCK"
    } else if warn_count > 0 {
        "WARN"
    } else {
        "PASS"
    };
    let mut changed_files: Vec<_> = files.keys().copied().collect();
    changed_files.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    let mut report = json!({
         "schemaVersion": 1, "verdict": verdict, "base": null, "head": head, "mergeBase": null, "range": null,
        "changedFiles": changed_files,
        "changedSymbols": impacted_nodes.iter().filter(|node| SYMBOL_KINDS.contains(&node.kind)).map(|node| node.symbol()).collect::<Vec<_>>(),
        "impactedContracts": impacted_claims.iter().filter(|claim| claim.kind == "contract").map(|claim| claim.report()).collect::<Vec<_>>(),
        "impactedInvariants": invariant_claims.iter().map(|claim| claim.report()).collect::<Vec<_>>(),
        "recommendedTests": tests.iter().map(|test| match test.file_path {
            Some(file) => json!({"name":test.name,"file":file}),
            None => json!({"name":test.name}),
        }).collect::<Vec<_>>(),
        "contradictions": conflicts.iter().map(|claim| claim.report()).collect::<Vec<_>>(),
        "unknowns": unknowns,
        "findings": findings,
    });
    if !consumers.is_empty() {
        report["impactedConsumers"] = json!(consumers);
    }
    if !co_changes.is_empty() {
        report["coChangedFiles"] = json!(co_changes.iter().map(|change| json!({
            "file": change.file, "coChanged": change.co_changed.iter().map(|other| json!({"file":other.file,"commits":other.commits})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>());
    }
    report["summary"] = json!({"blockCount":block_count,"warnCount":warn_count});
    Ok(LegacyVerification {
        report,
        impacted_nodes: impacted_nodes.len(),
    })
}

fn findings<'a>(
    rules: &[Rule<'_>],
    index: &Index<'a>,
    impacted: &[&Node<'a>],
    untested: &[&Node<'a>],
    conflict_count: usize,
    head: Option<&general::HeadCoverage<'_>>,
    guard_only: &HashSet<&str>,
) -> (Vec<Value>, usize, usize) {
    let mut tiers = HashMap::new();
    for rule in rules {
        tiers.entry(rule.when).or_insert_with(|| rule.tier());
    }
    let mut findings = Vec::new();
    let mut blocks = 0;
    let mut warnings = 0;
    for rule in rules {
        let (nodes, message): (Vec<_>, _) =
            if rule.when == "contradiction_unresolved" && conflict_count > 0 {
                (
                    impacted
                        .iter()
                        .copied()
                        .filter(|node| node.kind == "document")
                        .collect(),
                    format!("change touches {conflict_count} unresolved contradiction(s)"),
                )
            } else if let Some(prefix) = finding_prefix(rule.when) {
                let nodes: Vec<_> = untested
                    .iter()
                    .copied()
                    .filter(|node| matches_rule(rule.when, node, index))
                    .filter(|node| {
                        head.is_none_or(|coverage| {
                            !coverage.reported(rule.when, node)
                                && (!guard_only.contains(node.id)
                                    || coverage.lost(rule.when, node, index))
                        })
                    })
                    .collect();
                if nodes.is_empty() {
                    continue;
                }
                let names = nodes
                    .iter()
                    .map(|node| node.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                (nodes, format!("{prefix}: {names}"))
            } else {
                continue;
            };
        match rule.severity {
            Severity::Block => blocks += 1,
            Severity::Warn => warnings += 1,
        }
        findings.push(json!({
            "rule": rule.when, "tier": tiers[rule.when], "severity": rule.severity,
            "message": message, "nodeIds": nodes.iter().map(|node| node.id).collect::<Vec<_>>(),
            "locations": nodes.iter().filter_map(|node| node.location()).collect::<Vec<_>>(),
        }));
    }
    (findings, blocks, warnings)
}

fn unknowns<'a>(
    empty: bool,
    invariants: &[&Claim<'_>],
    untested: &[&Node<'a>],
    index: &Index<'a>,
) -> Vec<String> {
    let mut values = Vec::new();
    if empty {
        values.push("No changes detected in the diff.".to_string());
    }
    values.extend(
        invariants
            .iter()
            .filter(|claim| claim.verification_status != "tested")
            .map(|claim| format!("Impacted invariant is not test-backed: {}", claim.statement)),
    );
    for node in untested {
        let invariants = index.out(node.id, "constrained_by");
        if invariants.is_empty() {
            continue;
        }
        let names = invariants
            .iter()
            .filter_map(|id| index.nodes.get(id).map(|node| node.name))
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        values.push(format!("\"{}\" is constrained by [{names}] but has no test — behaviour under change is unverified.", node.name));
    }
    let mut seen = HashSet::new();
    values.retain(|value| seen.insert(value.clone()));
    values
}

pub fn legacy_changed_files(patch: &[u8]) -> Result<Vec<String>, VerifyDiffError> {
    Ok(legacy_modified_hunks(patch)?
        .keys()
        .map(|path| (*path).to_owned())
        .collect())
}

pub fn legacy_modified_hunks(
    patch: &[u8],
) -> Result<BTreeMap<&str, Vec<DiffHunk>>, VerifyDiffError> {
    patch::modified_files(patch)
}
