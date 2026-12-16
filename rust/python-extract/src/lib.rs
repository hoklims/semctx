#[cfg(feature = "pinned-lezer")]
mod pinned;

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt;
use std::sync::LazyLock;
use tree_sitter::{Node, Parser};

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PythonSource<'a> {
    #[serde(borrow)]
    pub rel_path: Cow<'a, str>,
    #[serde(borrow)]
    pub source: Cow<'a, str>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReferenceRequired {
    Path,
    DuplicatePath,
    Parser,
    Syntax,
    Import,
    RuntimeImport,
    Nesting,
    GraphMarker,
    GraphMarkerConflict,
    GraphImportCollision,
}

impl fmt::Display for ReferenceRequired {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Path => "invalid source path",
            Self::DuplicatePath => "duplicate source path",
            Self::Parser => "Python grammar unavailable",
            Self::Syntax => "syntax outside supported slice",
            Self::Import => "import outside supported slice",
            Self::RuntimeImport => "runtime import outside supported slice",
            Self::Nesting => "nesting outside supported slice",
            Self::GraphMarker => "graph marker outside supported slice",
            Self::GraphMarkerConflict => "conflicting Python marker statements",
            Self::GraphImportCollision => "import identity collision",
        })
    }
}

impl std::error::Error for ReferenceRequired {}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PythonExtraction {
    pub modules: Vec<Module>,
    pub symbols: Vec<Symbol>,
    pub imports: Vec<Import>,
    pub limitations: Vec<PythonLimitation>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PythonLimitation {
    pub kind: LimitationKind,
    pub rel_path: String,
    pub detail: String,
    pub range: SourceRange,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LimitationKind {
    ParseError,
    StarImport,
    DynamicImport,
    SysPathMutation,
    UnresolvedConstruct,
}

impl LimitationKind {
    fn as_str(&self) -> &'static str {
        match self {
            Self::ParseError => "parse-error",
            Self::StarImport => "star-import",
            Self::DynamicImport => "dynamic-import",
            Self::SysPathMutation => "sys-path-mutation",
            Self::UnresolvedConstruct => "unresolved-construct",
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Module {
    pub rel_path: String,
    pub range: SourceRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRange {
    pub start_offset: usize,
    pub end_offset: usize,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Symbol {
    pub name: String,
    pub kind: SymbolKind,
    pub rel_path: String,
    pub scope: Vec<String>,
    pub range: SourceRange,
    pub markers: Vec<Marker>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SymbolKind {
    Function,
    Class,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub tag: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Import {
    pub kind: ImportKind,
    pub from_rel_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    pub relative_level: usize,
    pub names: Vec<ImportName>,
    pub range: SourceRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportKind {
    Import,
    From,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct ImportName {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExtractionPolicy {
    Strict,
    ReadOnlyPreview,
    Ordinary,
}

mod ordinary;

#[derive(Default)]
struct ExtractedPython {
    facts: PythonExtraction,
    eof_parse_errors: Vec<(String, usize)>,
}

pub fn extract_python(inputs: &[PythonSource<'_>]) -> Result<PythonExtraction, ReferenceRequired> {
    Ok(extract_with_policy(inputs, ExtractionPolicy::Strict)?.facts)
}

fn extract_with_policy(
    inputs: &[PythonSource<'_>],
    policy: ExtractionPolicy,
) -> Result<ExtractedPython, ReferenceRequired> {
    let mut sources = inputs
        .iter()
        .map(|file| {
            let path = file.rel_path.as_ref();
            let source = file.source.as_ref();
            let normalized = path.replace('\\', "/");
            let path = normalized.strip_prefix("./").unwrap_or(&normalized);
            let drive = path
                .as_bytes()
                .get(..3)
                .is_some_and(|bytes| bytes[0].is_ascii_alphabetic() && bytes[1..] == *b":/");
            if path.is_empty()
                || path.starts_with('/')
                || drive
                || path.split('/').any(|p| p == "..")
            {
                return Err(ReferenceRequired::Path);
            }
            Ok((path.to_owned(), source))
        })
        .collect::<Result<Vec<_>, _>>()?;
    sources.sort_by(|(left, _), (right, _)| left.encode_utf16().cmp(right.encode_utf16()));
    if sources.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(ReferenceRequired::DuplicatePath);
    }

    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .map_err(|_| ReferenceRequired::Parser)?;
    let mut extracted = ExtractedPython::default();
    for (path, source) in sources {
        let tree = parser
            .parse(source, None)
            .ok_or(ReferenceRequired::Parser)?;
        let root = tree.root_node();
        let positions = Positions::new(source);
        let unfinished = match (root.has_error(), policy) {
            (false, _) => None,
            (true, ExtractionPolicy::Strict | ExtractionPolicy::Ordinary) => {
                return Err(ReferenceRequired::Syntax);
            }
            (true, ExtractionPolicy::ReadOnlyPreview) => Some(
                terminal_open_function(root, &positions, &path).ok_or(ReferenceRequired::Syntax)?,
            ),
        };
        extracted.facts.modules.push(Module {
            rel_path: path.clone(),
            range: positions.range(0, source.len()),
        });
        let first_import = extracted.facts.imports.len();
        visit(
            root,
            &path,
            &positions,
            &mut Vec::new(),
            &mut extracted.facts,
            0,
            policy,
        )?;
        if policy == ExtractionPolicy::Ordinary {
            ordinary::limitations(
                root,
                &path,
                &positions,
                &extracted.facts.imports[first_import..],
                &mut extracted.facts.limitations,
            )?;
        }
        if let Some(symbol) = unfinished {
            extracted.facts.symbols.push(symbol);
            let line = positions.range(source.len(), source.len()).start_line;
            extracted.eof_parse_errors.push((path, line));
        }
    }
    Ok(extracted)
}

fn terminal_open_function(root: Node<'_>, positions: &Positions<'_>, path: &str) -> Option<Symbol> {
    let count = u32::try_from(root.named_child_count().checked_sub(1)?).ok()?;
    let error = root.named_child(count)?;
    if !error.is_error()
        || error.start_position().column != 0
        || error.named_child_count() != 1
        || (0..count).any(|index| {
            root.named_child(index)
                .is_none_or(|child| child.has_error())
        })
    {
        return None;
    }
    let identifier = error.named_child(0)?;
    let name = &positions.source[identifier.byte_range()];
    let declaration = &positions.source[error.byte_range()];
    let suffix = &positions.source[error.end_byte()..];
    if identifier.kind() != "identifier"
        || !name.is_ascii()
        || declaration.strip_prefix("def ")?.strip_suffix('(')? != name
        || !suffix
            .replace("\r\n", "\n")
            .bytes()
            .all(|byte| matches!(byte, b' ' | b'\t' | b'\n'))
        || !markers(&positions.lines, error.start_position().row).is_empty()
    {
        return None;
    }
    Some(Symbol {
        name: name.to_owned(),
        kind: SymbolKind::Function,
        rel_path: path.to_owned(),
        scope: Vec::new(),
        range: positions.range(error.start_byte(), error.end_byte()),
        markers: Vec::new(),
    })
}

struct Positions<'a> {
    source: &'a str,
    lines: Vec<&'a str>,
    offsets: Vec<usize>,
    line_starts: Vec<usize>,
}

impl<'a> Positions<'a> {
    fn new(source: &'a str) -> Self {
        let mut offsets = vec![0; source.len() + 1];
        let mut line_starts = vec![0];
        let mut utf16 = 0;
        for (byte, ch) in source.char_indices() {
            offsets[byte] = utf16;
            utf16 += ch.len_utf16();
            if ch == '\n' {
                line_starts.push(utf16);
            }
        }
        offsets[source.len()] = utf16;
        Self {
            source,
            lines: source
                .split('\n')
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .collect(),
            offsets,
            line_starts,
        }
    }

    fn range(&self, start: usize, end: usize) -> SourceRange {
        let start = self.offsets[start];
        let end = self.offsets[end];
        let first = self.line_starts.partition_point(|offset| *offset <= start);
        let last = self.line_starts.partition_point(|offset| *offset <= end);
        SourceRange {
            start_offset: start,
            end_offset: end,
            start_line: first,
            start_column: start - self.line_starts[first - 1] + 1,
            end_line: last,
            end_column: end - self.line_starts[last - 1] + 1,
        }
    }
}

fn visit<'a>(
    node: Node<'a>,
    path: &str,
    positions: &Positions<'a>,
    scope: &mut Vec<&'a str>,
    facts: &mut PythonExtraction,
    depth: usize,
    policy: ExtractionPolicy,
) -> Result<(), ReferenceRequired> {
    if depth >= 256 {
        return Err(ReferenceRequired::Nesting);
    }
    let source = positions.source;
    let kind = match node.kind() {
        "function_definition" => Some(SymbolKind::Function),
        "class_definition" => Some(SymbolKind::Class),
        "future_import_statement" | "import_statement" | "import_from_statement" => {
            add_imports(node, path, positions, &mut facts.imports, policy)?;
            None
        }
        "call" if policy != ExtractionPolicy::Ordinary => {
            let target = node
                .child_by_field_name("function")
                .ok_or(ReferenceRequired::Syntax)?;
            let call = &source[target.byte_range()];
            if matches!(call, "__import__" | "exec")
                || call.contains("import_module")
                || call.contains(".path.")
            {
                return Err(ReferenceRequired::RuntimeImport);
            }
            None
        }
        _ => None,
    };
    if let Some(kind) = kind {
        if policy != ExtractionPolicy::Strict && !has_nonempty_body(node) {
            return Err(ReferenceRequired::Syntax);
        }
        let name_node = node
            .child_by_field_name("name")
            .ok_or(ReferenceRequired::Syntax)?;
        let name = &source[name_node.byte_range()];
        let start = node.start_byte();
        let body_end = end_before_standalone_comments(node, source);
        let end = start + source[start..body_end].trim_end_matches(js_space).len();
        let anchor = node
            .parent()
            .filter(|parent| parent.kind() == "decorated_definition")
            .unwrap_or(node);
        let markers = markers(&positions.lines, anchor.start_position().row);
        facts.symbols.push(Symbol {
            name: name.to_owned(),
            kind,
            rel_path: path.to_owned(),
            scope: scope.iter().map(|name| (*name).to_owned()).collect(),
            range: positions.range(start, end),
            markers,
        });
        scope.push(name);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        visit(child, path, positions, scope, facts, depth + 1, policy)?;
    }
    if kind.is_some() {
        scope.pop();
    }
    Ok(())
}

fn end_before_standalone_comments(node: Node<'_>, source: &str) -> usize {
    let mut cursor = node.walk();
    let mut end = node.end_byte();
    loop {
        while cursor.goto_last_child() {}
        let tail = cursor.node();
        let start = tail.start_byte();
        let line_start = start - tail.start_position().column;
        if tail.kind() != "comment"
            || !source[line_start..start]
                .bytes()
                .all(|byte| matches!(byte, b' ' | b'\t'))
        {
            return end;
        }
        end = start;
        while !cursor.goto_previous_sibling() {
            if !cursor.goto_parent() {
                return end;
            }
        }
    }
}

fn js_space(ch: char) -> bool {
    matches!(ch, '\t'..='\r' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
        | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn indentation(line: &str) -> &str {
    let count = line
        .bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    &line[..count]
}

fn markers(lines: &[&str], anchor: usize) -> Vec<Marker> {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"@(?i-u:(capability|invariant|contract|risk|boundedcontext|tag))[ \t]+([A-Za-z0-9][A-Za-z0-9_-]*)[ \t]*(?::[ \t]*([^\r\n]+))?")
            .expect("marker pattern is valid")
    });
    let indent = indentation(lines[anchor]);
    let comments: Vec<_> = lines[..anchor]
        .iter()
        .rev()
        .map_while(|line| {
            let own_indent = indentation(line);
            if own_indent != indent || line.contains(['\r', '\u{2028}', '\u{2029}']) {
                return None;
            }
            line[own_indent.len()..].strip_prefix('#')
        })
        .collect();
    comments
        .into_iter()
        .rev()
        .flat_map(|comment| MARKER.captures_iter(comment))
        .map(|capture| {
            let tag = capture[1].to_ascii_lowercase();
            let tag = if tag == "boundedcontext" {
                "boundedContext"
            } else {
                &tag
            };
            Marker {
                tag: tag.to_owned(),
                slug: capture[2].to_owned(),
                statement: capture
                    .get(3)
                    .map(|text| text.as_str().trim_matches(js_space))
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned),
            }
        })
        .collect()
}

fn add_imports(
    node: Node<'_>,
    path: &str,
    positions: &Positions<'_>,
    output: &mut Vec<Import>,
    policy: ExtractionPolicy,
) -> Result<(), ReferenceRequired> {
    let source = positions.source;
    let range = positions.range(node.start_byte(), node.end_byte());
    let mut cursor = node.walk();
    let wildcard = node
        .named_children(&mut cursor)
        .any(|child| child.kind() == "wildcard_import");
    let mut names = node
        .children_by_field_name("name", &mut cursor)
        .map(|name| {
            let (node, alias) = if name.kind() == "aliased_import" {
                (
                    name.child_by_field_name("name")
                        .ok_or(ReferenceRequired::Import)?,
                    Some(
                        name.child_by_field_name("alias")
                            .ok_or(ReferenceRequired::Import)?,
                    ),
                )
            } else {
                (name, None)
            };
            let name = &source[node.byte_range()];
            if name.chars().any(js_space) {
                return Err(ReferenceRequired::Import);
            }
            Ok(ImportName {
                name: name.to_owned(),
                alias: alias.map(|alias| source[alias.byte_range()].to_owned()),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if wildcard {
        let supported = match policy {
            ExtractionPolicy::Ordinary => node.kind() == "import_from_statement",
            ExtractionPolicy::ReadOnlyPreview => plain_top_level_star(node, positions),
            ExtractionPolicy::Strict => false,
        };
        if !supported || !names.is_empty() {
            return Err(ReferenceRequired::Import);
        }
        names.push(ImportName {
            name: "*".into(),
            alias: None,
        });
    } else if names.is_empty() || names.iter().any(|name| name.name == "*") {
        return Err(ReferenceRequired::Import);
    }
    if node.kind() == "import_statement" {
        for name in names {
            if policy != ExtractionPolicy::Ordinary && runtime_module(&name.name) {
                return Err(ReferenceRequired::RuntimeImport);
            }
            output.push(Import {
                kind: ImportKind::Import,
                from_rel_path: path.to_owned(),
                module: Some(name.name.clone()),
                relative_level: 0,
                names: vec![name],
                range,
            });
        }
        return Ok(());
    }

    let raw = if node.kind() == "future_import_statement" {
        "__future__"
    } else {
        let module = node
            .child_by_field_name("module_name")
            .ok_or(ReferenceRequired::Import)?;
        &source[module.byte_range()]
    };
    if raw.chars().any(js_space) {
        return Err(ReferenceRequired::Import);
    }
    let name = raw.trim_start_matches('.');
    if policy != ExtractionPolicy::Ordinary && runtime_module(name) {
        return Err(ReferenceRequired::RuntimeImport);
    }
    output.push(Import {
        kind: ImportKind::From,
        from_rel_path: path.to_owned(),
        module: (!name.is_empty()).then(|| name.to_owned()),
        relative_level: raw.len() - name.len(),
        names,
        range,
    });
    Ok(())
}

fn has_nonempty_body(node: Node<'_>) -> bool {
    node.child_by_field_name("body").is_some_and(|body| {
        let mut cursor = body.walk();
        body.named_children(&mut cursor)
            .any(|child| child.kind() != "comment")
    })
}

fn plain_top_level_star(node: Node<'_>, positions: &Positions<'_>) -> bool {
    let start = node.start_position();
    let statement = &positions.source[node.byte_range()];
    node.kind() == "import_from_statement"
        && node
            .parent()
            .is_some_and(|parent| parent.kind() == "module")
        && start.column == 0
        && start.row == node.end_position().row
        && statement.is_ascii()
        && positions.lines[start.row].trim_end_matches([' ', '\t']) == statement
}

fn runtime_module(name: &str) -> bool {
    matches!(name.split('.').next(), Some("sys" | "importlib"))
}

mod import_resolution;

pub use import_resolution::{PythonImportResolution, ResolvedPythonImport, resolve_python_imports};

mod graph;

pub use graph::{
    PythonGraphFile, PythonGraphInput, PythonGraphRole, python_graph_facts,
    python_ordinary_graph_facts,
};

#[cfg(any(unix, windows))]
mod sidecar;

#[cfg(any(unix, windows))]
pub use sidecar::{python_setup_polyglot_fragment, python_sidecar};

#[cfg(feature = "pinned-lezer")]
fn extract_pinned(sources: &[PythonSource<'_>]) -> Result<ExtractedPython, ReferenceRequired> {
    #[derive(Deserialize)]
    struct Response {
        result: PythonExtraction,
    }
    let input = serde_json::to_string(sources).map_err(|_| ReferenceRequired::Parser)?;
    let output = pinned::call(input).map_err(|_| ReferenceRequired::Parser)?;
    let response: Response =
        serde_json::from_str(&output).map_err(|_| ReferenceRequired::Syntax)?;
    Ok(ExtractedPython {
        facts: response.result,
        eof_parse_errors: Vec::new(),
    })
}

#[cfg(all(feature = "pinned-lezer", any(unix, windows)))]
pub use sidecar::{
    python_composition_fragment, python_index_config, python_index_inputs,
    python_workspace_document_fragment, reconstruct_python_index_inputs, root_pyproject_name,
};

#[cfg(all(any(unix, windows), feature = "mixed-source-proof-witness"))]
pub use sidecar::verify_single_mixed_python_source;

#[cfg(all(unix, feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
pub use sidecar::workspace_ledger_with_docs_links;
#[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
pub use sidecar::{reconstruct_python_workspace_ledger, workspace_ledger_probe};

#[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
pub fn with_workspace_extraction_reuse<T>(operation: impl FnOnce() -> T) -> T {
    pinned::with_workspace_extraction_reuse(operation)
}
