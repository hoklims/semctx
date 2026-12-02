use regex::Regex;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt;
use std::sync::LazyLock;
use tree_sitter::{Node, Parser};

#[derive(Debug, Deserialize)]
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
            Self::GraphMarkerConflict => "conflicting Python invariant statements",
            Self::GraphImportCollision => "import identity collision",
        })
    }
}

impl std::error::Error for ReferenceRequired {}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct PythonExtraction {
    pub modules: Vec<Module>,
    pub symbols: Vec<Symbol>,
    pub imports: Vec<Import>,
    pub limitations: [(); 0],
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Module {
    pub rel_path: String,
    pub range: SourceRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRange {
    pub start_offset: usize,
    pub end_offset: usize,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Symbol {
    pub name: String,
    pub kind: SymbolKind,
    pub rel_path: String,
    pub scope: Vec<String>,
    pub range: SourceRange,
    pub markers: Vec<Marker>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SymbolKind {
    Function,
    Class,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Marker {
    pub tag: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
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

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportKind {
    Import,
    From,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ImportName {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImportPolicy {
    ExplicitNames,
    TopLevelStarPreview,
}

pub fn extract_python(inputs: &[PythonSource<'_>]) -> Result<PythonExtraction, ReferenceRequired> {
    extract_with_import_policy(inputs, ImportPolicy::ExplicitNames)
}

fn extract_with_import_policy(
    inputs: &[PythonSource<'_>],
    import_policy: ImportPolicy,
) -> Result<PythonExtraction, ReferenceRequired> {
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
    let mut facts = PythonExtraction::default();
    for (path, source) in sources {
        let tree = parser
            .parse(source, None)
            .ok_or(ReferenceRequired::Parser)?;
        if tree.root_node().has_error() {
            return Err(ReferenceRequired::Syntax);
        }
        let positions = Positions::new(source);
        facts.modules.push(Module {
            rel_path: path.clone(),
            range: positions.range(0, source.len()),
        });
        visit(
            tree.root_node(),
            &path,
            &positions,
            &mut Vec::new(),
            &mut facts,
            0,
            import_policy,
        )?;
    }
    Ok(facts)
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
    import_policy: ImportPolicy,
) -> Result<(), ReferenceRequired> {
    if depth >= 256 {
        return Err(ReferenceRequired::Nesting);
    }
    let source = positions.source;
    let kind = match node.kind() {
        "function_definition" => Some(SymbolKind::Function),
        "class_definition" => Some(SymbolKind::Class),
        "future_import_statement" | "import_statement" | "import_from_statement" => {
            add_imports(node, path, positions, &mut facts.imports, import_policy)?;
            None
        }
        "call" => {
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
        let name_node = node
            .child_by_field_name("name")
            .ok_or(ReferenceRequired::Syntax)?;
        let name = &source[name_node.byte_range()];
        let start = node.start_byte();
        let end = start + source[node.byte_range()].trim_end_matches(js_space).len();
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
        visit(
            child,
            path,
            positions,
            scope,
            facts,
            depth + 1,
            import_policy,
        )?;
    }
    if kind.is_some() {
        scope.pop();
    }
    Ok(())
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
    import_policy: ImportPolicy,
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
        if import_policy != ImportPolicy::TopLevelStarPreview
            || !plain_top_level_star(node, positions)
            || !names.is_empty()
        {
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
            if runtime_module(&name.name) {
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
    if runtime_module(name) {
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

pub use graph::{PythonGraphFile, PythonGraphInput, PythonGraphRole, python_graph_facts};

#[cfg(any(unix, windows))]
mod sidecar;

#[cfg(any(unix, windows))]
pub use sidecar::{python_setup_polyglot_fragment, python_sidecar};
