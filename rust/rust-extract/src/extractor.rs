use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::LazyLock;
use tree_sitter::{Node, Parser, WasmStore, wasmtime::Engine};

const JS_SPACE: &str =
    r"[\u0009-\u000D\u0020\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000\uFEFF]";
static TEST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^#\[{JS_SPACE}*test{JS_SPACE}*\]$")).unwrap());
static CFG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^#\[{JS_SPACE}*cfg(?:_attr)?{JS_SPACE}*\(")).unwrap());
static CFG_TEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^#\[{JS_SPACE}*cfg{JS_SPACE}*\({JS_SPACE}*test{JS_SPACE}*\){JS_SPACE}*\]$"
    ))
    .unwrap()
});
static DOC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"^#\[{JS_SPACE}*doc{JS_SPACE}*={JS_SPACE}*"([^"\\]*)"{JS_SPACE}*\]$"#
    ))
    .unwrap()
});
static MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"@(?i-u:(capability|invariant|contract|risk|boundedcontext|tag))[ \t]+([A-Za-z0-9][A-Za-z0-9_-]*)[ \t]*(?::[ \t]*([^\r\n]+))?").unwrap()
});

#[derive(Default)]
struct Extraction {
    symbols: Vec<Value>,
    limitations: Vec<Value>,
    queries: Vec<Value>,
}

fn range(node: Node<'_>) -> Value {
    json!({
        "startOffset":node.start_byte()/2, "endOffset":node.end_byte()/2,
        "startLine":node.start_position().row+1, "endLine":node.end_position().row+1,
        "startColumn":node.start_position().column/2+1, "endColumn":node.end_position().column/2+1,
    })
}

fn text(input: &[u16], node: Node<'_>) -> String {
    String::from_utf16_lossy(&input[node.start_byte() / 2..node.end_byte() / 2])
}

fn attributes(input: &[u16], node: Node<'_>) -> Vec<(String, Value)> {
    let mut list = Vec::new();
    let mut previous = node.prev_named_sibling();
    while let Some(node) = previous {
        if !matches!(
            node.kind(),
            "attribute_item" | "line_comment" | "block_comment"
        ) {
            break;
        }
        list.push((text(input, node), range(node)));
        previous = node.prev_named_sibling();
    }
    list.reverse();
    list
}

fn trim_js_whitespace(text: &str) -> &str {
    text.trim_matches(|character: char| {
        matches!(
            character,
            '\u{0009}'..='\u{000D}' | '\u{0020}' | '\u{00A0}' | '\u{1680}' |
            '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' |
            '\u{205F}' | '\u{3000}' | '\u{FEFF}'
        )
    })
}

fn markers(attrs: &[(String, Value)]) -> Vec<Value> {
    let mut result = Vec::new();
    for (attribute, range) in attrs {
        let doc = if attribute.starts_with("///") && !attribute.starts_with("////") {
            attribute.get(3..)
        } else if attribute.starts_with("/**") && !attribute.starts_with("/***") {
            attribute.get(3..attribute.len() - 2)
        } else {
            DOC.captures(attribute)
                .and_then(|capture| capture.get(1))
                .map(|value| value.as_str())
        };
        let Some(doc) = doc else {
            continue;
        };
        for fields in MARKER.captures_iter(doc) {
            let tag = fields[1].to_ascii_lowercase();
            let tag = if tag == "boundedcontext" {
                "boundedContext"
            } else {
                &tag
            };
            let mut item = json!({"tag":tag, "slug":&fields[2]});
            if let Some(statement) = fields
                .get(3)
                .map(|value| trim_js_whitespace(value.as_str()))
                .filter(|value| !value.is_empty())
            {
                item["statement"] = json!(statement);
            }
            item["range"] = range.clone();
            result.push(item);
        }
    }
    result
}

fn declaration(
    path: &str,
    input: &[u16],
    node: Node<'_>,
    scope: &[String],
    attrs: &[(String, Value)],
) -> Option<(String, Value)> {
    let name_node = node.child_by_field_name("name");
    let mut name = name_node.map(|name| text(input, name));
    let kind = match node.kind() {
        "function_item" | "function_signature_item" => {
            if attrs.iter().any(|(attribute, _)| TEST.is_match(attribute)) {
                "test"
            } else {
                "function"
            }
        }
        "struct_item" | "trait_item" | "type_item" | "union_item" => "type",
        "enum_item" => "enum",
        "mod_item" => "module",
        "impl_item" => {
            let target = node
                .child_by_field_name("type")
                .map(|target| text(input, target))
                .unwrap_or_else(|| "undefined".to_owned());
            name = Some(match node.child_by_field_name("trait") {
                Some(trait_name) => format!("impl {} for {target}", text(input, trait_name)),
                None => format!("impl {target}"),
            });
            "symbol"
        }
        _ => return None,
    };
    let name = name?;
    let mut walker = node.walk();
    let visibility = node
        .named_children(&mut walker)
        .find(|child| child.kind() == "visibility_modifier")
        .map_or_else(|| "private".to_owned(), |value| text(input, value));
    let attributes: Vec<_> = attrs.iter().map(|(value, _)| value).collect();
    let result = json!({
        "relPath":path,"name":name,"kind":kind,"rustKind":node.kind(),"scope":scope,
        "visibility":visibility,"range":range(node),"nameRange":range(name_node.unwrap_or(node)),
        "attributes":attributes, "markers":markers(attrs),
    });
    let nested = if node.kind() == "trait_item" {
        format!("trait {name}")
    } else {
        name
    };
    Some((nested, result))
}

fn callable_name(node: Node<'_>) -> Option<Node<'_>> {
    if matches!(
        node.kind(),
        "identifier" | "type_identifier" | "field_identifier"
    ) {
        return Some(node);
    }
    ["function", "name", "field"]
        .into_iter()
        .find_map(|name| node.child_by_field_name(name))
        .and_then(callable_name)
}

fn import_targets<'tree>(node: Node<'tree>, targets: &mut Vec<Node<'tree>>) {
    match node.kind() {
        "use_as_clause" | "scoped_use_list" => {
            let field = if node.kind() == "use_as_clause" {
                "path"
            } else {
                "list"
            };
            if let Some(child) = node.child_by_field_name(field) {
                import_targets(child, targets);
            }
        }
        "use_list" => {
            let mut walker = node.walk();
            for child in node.named_children(&mut walker) {
                import_targets(child, targets);
            }
        }
        "use_wildcard" => {}
        _ => targets.extend(callable_name(node)),
    }
}

fn collect(root: Node<'_>, path: &str, input: &[u16], output: &mut Extraction) {
    let mut pending = vec![(root, Vec::<String>::new(), false)];
    while let Some((node, mut scope, conditional)) = pending.pop() {
        let attrs = attributes(input, node);
        let symbol = declaration(path, input, node, &scope, &attrs);
        let unqualified = conditional
            || attrs.iter().any(|(attribute, _)| {
                CFG.is_match(attribute) && (symbol.is_none() || !CFG_TEST.is_match(attribute))
            });
        let limitation = match node.kind() {
            "use_wildcard" => Some("glob-import"),
            "macro_invocation" | "macro_definition" => Some("macro-expansion"),
            "attribute_item" if CFG.is_match(&text(input, node)) => Some("conditional-source"),
            _ => None,
        };
        if let Some(kind) = limitation {
            output
                .limitations
                .push(json!({"relPath":path,"kind":kind,"range":range(node)}));
        }
        if !unqualified {
            let mut targets = Vec::new();
            let kind = match node.kind() {
                "use_declaration" => {
                    if let Some(argument) = node.child_by_field_name("argument") {
                        import_targets(argument, &mut targets);
                    }
                    "import"
                }
                "call_expression" => {
                    targets.extend(node.child_by_field_name("function").and_then(callable_name));
                    "call"
                }
                _ => "",
            };
            for target in targets {
                output.queries.push(json!({
                    "relPath":path,"kind":kind,"scope":scope,"range":range(node),"target":range(target)
                }));
            }
        }
        if let Some((nested, value)) = symbol {
            output.symbols.push(value);
            scope.push(nested);
        }
        let mut walker = node.walk();
        let children: Vec<_> = node.named_children(&mut walker).collect();
        pending.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child, scope.clone(), unqualified)),
        );
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RustSource {
    pub rel_path: String,
    pub source: String,
}

pub fn extract_rust(files: &[RustSource]) -> Result<Value, Box<dyn std::error::Error>> {
    let mut seen = BTreeSet::new();
    let mut sources = Vec::new();
    for file in files {
        let path = file.rel_path.as_str();
        if path.contains('\\')
            || path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && path.as_bytes().get(1) == Some(&b':')
            || path.split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return Err("RUST_SOURCE_PATH_INVALID".into());
        }
        if !seen.insert(path) {
            return Err("RUST_DUPLICATE_SOURCE".into());
        }
        sources.push((path, file.source.as_str()));
    }
    sources.sort_by(|left, right| left.0.encode_utf16().cmp(right.0.encode_utf16()));
    let mut store = WasmStore::new(&Engine::default())?;
    let language = store.load_language(
        "rust",
        include_bytes!(concat!(env!("OUT_DIR"), "/tree-sitter-rust.wasm")),
    )?;
    let mut parser = Parser::new();
    parser.set_wasm_store(store)?;
    parser.set_language(&language)?;
    let mut output = Extraction::default();
    for (path, source) in sources {
        let input: Vec<_> = source.encode_utf16().collect();
        let Some(tree) = parser.parse_utf16_le(&input, None) else {
            return Err("RUST_PARSE_CANCELLED".into());
        };
        let root = tree.root_node();
        if root.has_error() {
            output
                .limitations
                .push(json!({"relPath":path,"kind":"parse-error","range":range(root)}));
        }
        collect(root, path, &input, &mut output);
    }
    Ok(json!({
        "symbols": output.symbols,
        "limitations": output.limitations,
        "queries": output.queries,
    }))
}
