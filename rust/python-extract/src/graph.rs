use crate::{
    ExtractedPython, ExtractionPolicy, PythonSource, ReferenceRequired, Symbol, SymbolKind,
    extract_with_policy, resolve_python_imports,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PythonGraphInput<'a> {
    #[serde(borrow)]
    pub repository_identity: Cow<'a, str>,
    #[serde(borrow)]
    pub files: Vec<PythonGraphFile<'a>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PythonGraphFile<'a> {
    #[serde(borrow)]
    pub rel_path: Cow<'a, str>,
    #[serde(borrow)]
    pub content: Cow<'a, str>,
    pub role: PythonGraphRole,
}

#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PythonGraphRole {
    Source,
    Test,
}

pub fn python_graph_facts(input: &PythonGraphInput<'_>) -> Result<Value, ReferenceRequired> {
    graph_facts(input, ExtractionPolicy::Strict, extract_with_policy)
}

/// Keep runtime resolution limits visible in the ordinary, non-certifying index.
pub fn python_ordinary_graph_facts(
    input: &PythonGraphInput<'_>,
) -> Result<Value, ReferenceRequired> {
    graph_facts(input, ExtractionPolicy::Ordinary, extract_with_policy)
}

#[cfg(any(unix, windows))]
pub(crate) fn python_sidecar_facts(
    input: &PythonGraphInput<'_>,
    policy: ExtractionPolicy,
) -> Result<Value, ReferenceRequired> {
    #[cfg(feature = "pinned-lezer")]
    let extract = |sources: &[PythonSource<'_>], _| crate::extract_pinned(sources);
    #[cfg(not(feature = "pinned-lezer"))]
    let extract = extract_with_policy;
    graph_facts(input, policy, extract)
}

fn graph_facts(
    input: &PythonGraphInput<'_>,
    policy: ExtractionPolicy,
    extract: impl FnOnce(
        &[PythonSource<'_>],
        ExtractionPolicy,
    ) -> Result<ExtractedPython, ReferenceRequired>,
) -> Result<Value, ReferenceRequired> {
    let mut files_by_path = HashMap::new();
    let mut sources = Vec::new();
    for file in &input.files {
        let path = file.rel_path.as_ref();
        if path.contains(['\\', '\0'])
            || !path.ends_with(".py")
            || path.split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(ReferenceRequired::Path);
        }
        if files_by_path.insert(path, file.role).is_some() {
            return Err(ReferenceRequired::DuplicatePath);
        }
        sources.push(PythonSource {
            rel_path: Cow::Borrowed(path),
            source: Cow::Borrowed(file.content.as_ref()),
        });
    }

    let extracted = extract(&sources, policy)?;
    let extraction = extracted.facts;
    let divergent = marker_conflicts(&extraction.symbols, policy)?;

    let mut draft = GraphDraft::default();
    let mut modules = HashMap::new();
    for module in &extraction.modules {
        let path = module.rel_path.as_str();
        let role = files_by_path[path];
        let id = format!("{}:{path}", role.id_prefix());
        let evidence = [json!({"filePath": path, "sourceKind": role.source_kind()})];
        draft.push(
            path,
            json!({
                "factType": "node", "id": id, "kind": role.node_kind(),
                "name": path.rsplit('/').next(), "filePath": path,
                "evidence": evidence, "tags": [], "metadata": {}
            }),
        );
        draft.edge(
            path,
            "belongs_to",
            &id,
            &input.repository_identity,
            &evidence,
            json!({}),
        );
        modules.insert(path, ModuleOwner { id, role });
    }

    let mut grouped_symbols: HashMap<String, Vec<usize>> = HashMap::new();
    let mut symbol_ids = Vec::new();
    for (index, symbol) in extraction.symbols.iter().enumerate() {
        let scope = symbol
            .scope
            .iter()
            .map(String::as_str)
            .chain([symbol.name.as_str()])
            .collect::<Vec<_>>()
            .join(".");
        let kind = symbol_kind(symbol.kind);
        let id = format!("sym:{kind}:{}:{scope}", symbol.rel_path);
        grouped_symbols.entry(id.clone()).or_default().push(index);
        symbol_ids.push(id);
    }
    for (base, mut members) in grouped_symbols {
        if members.len() > 1 {
            members.sort_by_key(|&index| extraction.symbols[index].range.start_offset);
            for (ordinal, index) in members.into_iter().enumerate() {
                symbol_ids[index] = format!("{base}#{}", ordinal + 1);
            }
        }
    }

    for (symbol, id) in extraction.symbols.iter().zip(&symbol_ids) {
        let path = symbol.rel_path.as_str();
        let owner = &modules[path];
        let evidence = [range_evidence(path, &symbol.range, owner.role)];
        let mut tags = symbol
            .markers
            .iter()
            .filter(|marker| marker.tag == "tag")
            .map(|marker| &marker.slug)
            .collect::<Vec<_>>();
        tags.sort_by(|left, right| compare_text(left, right));
        let metadata = if symbol.scope.is_empty() {
            json!({})
        } else {
            json!({"scope": symbol.scope.join(".")})
        };
        let mut declaration = json!({
            "factType": "node", "id": id, "kind": symbol_kind(symbol.kind), "name": symbol.name,
            "filePath": path, "evidence": evidence, "tags": tags, "metadata": metadata
        });
        if let Some(context) = symbol
            .markers
            .iter()
            .find(|marker| marker.tag == "boundedContext")
        {
            declaration["boundedContext"] = json!(context.slug);
        }
        draft.push(path, declaration);
        draft.edge(path, "declares", &owner.id, id, &evidence, json!({}));
        for marker in &symbol.markers {
            let (prefix, kind, relation) = match marker.tag.as_str() {
                "capability" => ("cap", "capability", "implements_capability"),
                "invariant" => ("inv", "invariant", "constrained_by"),
                "contract" => ("contract", "contract", "declares"),
                "risk" => ("risk", "risk", "related_to"),
                "boundedContext" => ("bc", "bounded_context", "belongs_to"),
                "tag" => continue,
                _ => return Err(ReferenceRequired::GraphMarker),
            };
            let slug = marker_slug(&marker.slug);
            let marker_id = format!("{prefix}:{slug}");
            let (tags, metadata) = if kind == "bounded_context" {
                (json!([]), json!({}))
            } else if divergent.contains(&(marker.tag.as_str(), slug)) {
                (json!(["from-code", "statement-divergent"]), json!({}))
            } else {
                let metadata = match &marker.statement {
                    Some(statement) => json!({"statement": statement}),
                    None => json!({}),
                };
                (json!(["from-code"]), metadata)
            };
            draft.push(
                path,
                json!({
                    "factType": "node", "id": marker_id, "kind": kind, "name": marker.slug,
                    "evidence": evidence, "tags": tags, "metadata": metadata
                }),
            );
            draft.edge(path, relation, id, &marker_id, &evidence, json!({}));
        }
    }

    let mut imports = resolve_python_imports(&extraction);
    let mut import_edges = HashMap::new();
    for import in imports.resolved {
        let path = import.from_rel_path;
        let from = &modules[path];
        let to = &modules[import.to_rel_path];
        let key = json!([from.id, to.id]).to_string();
        let group = import_edges.entry(key).or_insert_with(|| ImportEdge {
            path,
            from: &from.id,
            to: &to.id,
            evidence: BTreeMap::new(),
            specifiers: HashSet::new(),
        });
        let evidence = range_evidence(path, import.range, from.role);
        let evidence_key = json!([
            import.range.end_line,
            path,
            from.role.source_kind(),
            import.range.start_line
        ])
        .to_string();
        group.evidence.insert(evidence_key, evidence);
        group.specifiers.insert(import.specifier);
    }
    let mut import_edges = import_edges.into_iter().collect::<Vec<_>>();
    import_edges.sort_by(|(left, _), (right, _)| compare_text(left, right));
    let mut import_ids = HashSet::new();
    for (_, group) in import_edges {
        // The ordinary producer sends complete, already distinct endpoint
        // tuples to the cross-language projector. Other consumers depend
        // on the short key being unique within this batch.
        if policy != ExtractionPolicy::Ordinary
            && !import_ids.insert(edge_endpoints_hash(group.from, group.to))
        {
            return Err(ReferenceRequired::GraphImportCollision);
        }
        let mut specifiers = group.specifiers.into_iter().collect::<Vec<_>>();
        specifiers.sort_by(|left, right| compare_text(left, right));
        let metadata = match specifiers.as_slice() {
            [specifier] => json!({"specifier": specifier}),
            _ => json!({"specifiers": json!(specifiers).to_string()}),
        };
        let evidence = group.evidence.into_values().collect::<Vec<_>>();
        draft.edge(
            group.path, "imports", group.from, group.to, &evidence, metadata,
        );
    }

    for limitation in &extraction.limitations {
        let reasons = imports
            .reasons_by_path
            .entry(&limitation.rel_path)
            .or_default();
        reasons.push(format!(
            "{}:{}:{}",
            limitation.kind.as_str(),
            limitation.range.start_line,
            limitation.detail
        ));
        reasons.sort_by(|left, right| compare_text(left, right));
        reasons.dedup();
    }
    for (path, line) in &extracted.eof_parse_errors {
        let reasons = imports.reasons_by_path.entry(path).or_default();
        reasons.push(format!(
            "parse-error:{line}:Lezer reported an error node; extraction for this construct is incomplete"
        ));
        reasons.sort_by(|left, right| compare_text(left, right));
    }
    Ok(json!({"factsByPath": draft.facts_by_path, "reasonsByPath": imports.reasons_by_path}))
}

// The marker grammar only captures ASCII letters, digits, underscores and
// hyphens. As in core/ids.ts, normalize the ID only and truncate after joining.
fn marker_slug(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len().min(60));
    for part in raw.split(['-', '_']).filter(|part| !part.is_empty()) {
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.extend(part.chars().take(60 - slug.len()));
        if slug.len() >= 60 {
            break;
        }
    }
    slug.make_ascii_lowercase();
    slug
}

// Keep every occurrence and its evidence. A contradictory statement anywhere
// in this Python batch removes the statement from all occurrences of its ID.
fn marker_conflicts(
    symbols: &[Symbol],
    policy: ExtractionPolicy,
) -> Result<HashSet<(&str, String)>, ReferenceRequired> {
    let mut statements = HashMap::new();
    let mut divergent = HashSet::new();
    for symbol in symbols {
        let mut has_context = false;
        for marker in symbol.markers.iter().filter(|marker| marker.tag != "tag") {
            let tag = marker.tag.as_str();
            let statement = marker.statement.as_deref();
            if policy != ExtractionPolicy::Ordinary {
                if policy != ExtractionPolicy::ReadOnlyPreview || !canonical_slug(&marker.slug) {
                    return Err(ReferenceRequired::GraphMarker);
                }
                match (tag, statement) {
                    ("boundedContext", None) if !has_context => has_context = true,
                    ("capability" | "invariant", Some(_)) => {}
                    _ => return Err(ReferenceRequired::GraphMarker),
                }
            }
            let Some(statement) = statement.filter(|_| tag != "boundedContext") else {
                continue;
            };
            let key = (tag, marker_slug(&marker.slug));
            if statements
                .insert(key.clone(), statement)
                .is_none_or(|prior| prior == statement)
            {
                continue;
            }
            if policy != ExtractionPolicy::Ordinary {
                return Err(ReferenceRequired::GraphMarkerConflict);
            }
            divergent.insert(key);
        }
    }
    Ok(divergent)
}

fn canonical_slug(slug: &str) -> bool {
    slug.len() <= 60
        && slug.split('-').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn compare_text(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

impl PythonGraphRole {
    fn source_kind(self) -> &'static str {
        match self {
            Self::Source => "code",
            Self::Test => "test",
        }
    }

    fn node_kind(self) -> &'static str {
        match self {
            Self::Source => "module",
            Self::Test => "test",
        }
    }

    fn id_prefix(self) -> &'static str {
        match self {
            Self::Source => "mod",
            Self::Test => "test",
        }
    }
}

fn symbol_kind(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Class => "class",
        SymbolKind::Function => "function",
    }
}

fn range_evidence(path: &str, range: &crate::SourceRange, role: PythonGraphRole) -> Value {
    json!({
        "filePath": path, "startLine": range.start_line,
        "endLine": range.end_line, "sourceKind": role.source_kind()
    })
}

struct ModuleOwner {
    id: String,
    role: PythonGraphRole,
}

struct ImportEdge<'a> {
    path: &'a str,
    from: &'a str,
    to: &'a str,
    evidence: BTreeMap<String, Value>,
    specifiers: HashSet<String>,
}

pub(crate) fn edge_endpoints_hash(from: &str, to: &str) -> u32 {
    from.encode_utf16()
        .chain("->".encode_utf16())
        .chain(to.encode_utf16())
        .fold(0x811c9dc5, |hash, unit| {
            (hash ^ u32::from(unit)).wrapping_mul(0x01000193)
        })
}

#[derive(Default)]
struct GraphDraft<'a> {
    facts_by_path: BTreeMap<&'a str, Vec<Value>>,
    next_ordinal: usize,
}

impl<'a> GraphDraft<'a> {
    fn push(&mut self, path: &'a str, mut fact: Value) {
        fact["ordinal"] = json!(self.next_ordinal);
        self.next_ordinal += 1;
        self.facts_by_path.entry(path).or_default().push(fact);
    }

    fn edge(
        &mut self,
        path: &'a str,
        kind: &str,
        from: &str,
        to: &str,
        evidence: &[Value],
        metadata: Value,
    ) {
        self.push(
            path,
            json!({
                "factType": "edge", "kind": kind, "from": from, "to": to,
                "evidence": evidence, "metadata": metadata
            }),
        );
    }
}
