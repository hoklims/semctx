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

#[derive(Clone, Copy, Default)]
struct IndexContext {
    conditional: bool,
    test: bool,
}

enum Guard {
    TestFunction,
    TestConfig,
    Conditional,
}

fn single_argument(input: &[u16], args: Node<'_>, expected: &str) -> bool {
    let mut cursor = args.walk();
    let mut tokens = args.children(&mut cursor).filter(|n| !n.is_extra());
    tokens.next().is_some_and(|n| n.kind() == "(")
        && tokens
            .next()
            .is_some_and(|n| n.kind() == "identifier" && text(input, n) == expected)
        && tokens.next().is_some_and(|n| n.kind() == ")")
        && tokens.next().is_none()
}

// Enabling rustdoc's doc_cfg feature does not conditionally remove code.
// Recognize only that single attribute. A nested predicate is one token
// tree, so only a top-level comma can end it. Other attributes stay gated.
fn enables_doc_cfg_only(input: &[u16], args: Node<'_>) -> bool {
    let mut cursor = args.walk();
    let mut tokens = args.children(&mut cursor).filter(|n| !n.is_extra());
    if tokens.next().is_none_or(|t| t.kind() != "(")
        || tokens.next().is_none_or(|t| t.kind() == ",")
        || !tokens.any(|t| t.kind() == ",")
        || !tokens
            .next()
            .is_some_and(|t| t.kind() == "identifier" && text(input, t) == "feature")
        || !tokens
            .next()
            .is_some_and(|t| single_argument(input, t, "doc_cfg"))
    {
        return false;
    }
    let mut end = tokens.next();
    if end.is_some_and(|n| n.kind() == ",") {
        end = tokens.next();
    }
    end.is_some_and(|n| n.kind() == ")") && tokens.next().is_none()
}

// Inspect the parsed path and tokens so comments cannot hide a guard,
// introduce a guard in documentation, or join two distinct identifiers.
fn guard(input: &[u16], item: Node<'_>) -> Option<Guard> {
    let mut cursor = item.walk();
    let attr = item
        .named_children(&mut cursor)
        .find(|n| n.kind() == "attribute")?;
    let mut cursor = attr.walk();
    let mut fields = attr.named_children(&mut cursor).filter(|n| !n.is_extra());
    let name = fields.next()?;
    match text(input, name).trim_start_matches("r#") {
        "test" if fields.next().is_none() => Some(Guard::TestFunction),
        "cfg"
            if attr
                .child_by_field_name("arguments")
                .is_some_and(|args| single_argument(input, args, "test")) =>
        {
            Some(Guard::TestConfig)
        }
        "cfg_attr"
            if item.kind() == "inner_attribute_item"
                && attr
                    .child_by_field_name("arguments")
                    .is_some_and(|args| enables_doc_cfg_only(input, args)) =>
        {
            None
        }
        "cfg" | "cfg_attr" => Some(Guard::Conditional),
        _ => None,
    }
}

impl IndexContext {
    fn observe(&mut self, input: &[u16], item: Node<'_>, function: bool) {
        match guard(input, item) {
            Some(Guard::TestFunction) => self.test |= function,
            Some(Guard::TestConfig) => self.test = true,
            Some(Guard::Conditional) => self.conditional = true,
            None => {}
        }
    }

    fn include_inner<'tree>(&mut self, input: &[u16], children: impl Iterator<Item = Node<'tree>>) {
        for item in children {
            if item.kind() == "inner_attribute_item" {
                self.observe(input, item, false);
            }
        }
    }
}

fn attributes(
    input: &[u16],
    target: Node<'_>,
    mut nested: Option<&mut IndexContext>,
) -> Vec<(String, Value)> {
    let mut list = Vec::new();
    // Visit each run once, on its owner. Looking back from each comment
    // or attribute would repeatedly materialize all preceding doc strings.
    if nested.is_some()
        && matches!(
            target.kind(),
            "line_comment" | "block_comment" | "attribute_item" | "inner_attribute_item"
        )
    {
        return list;
    }
    let mut previous = target.prev_named_sibling();
    while let Some(node) = previous {
        if !matches!(
            node.kind(),
            "attribute_item" | "line_comment" | "block_comment"
        ) {
            break;
        }
        if node.kind() == "attribute_item"
            && let Some(context) = nested.as_deref_mut()
        {
            let function = matches!(target.kind(), "function_item" | "function_signature_item");
            context.observe(input, node, function);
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

fn collect(root: Node<'_>, path: &str, input: &[u16], output: &mut Extraction, for_index: bool) {
    let mut pending = vec![(
        root,
        Vec::<String>::new(),
        false,
        for_index.then(IndexContext::default),
    )];
    while let Some((node, mut scope, conditional, mut context)) = pending.pop() {
        let attrs = attributes(input, node, context.as_mut());
        let symbol = declaration(path, input, node, &scope, &attrs);
        let mut walker = node.walk();
        let children: Vec<_> = node.named_children(&mut walker).collect();
        if let Some(context) = &mut context {
            // Blocks and crates can lack a symbol. An inner attribute also
            // applies to the enclosing item whose body contains it.
            context.include_inner(input, children.iter().copied());
            if symbol.is_some()
                && let Some(body) = node.child_by_field_name("body")
            {
                let mut cursor = body.walk();
                context.include_inner(input, body.named_children(&mut cursor));
            }
        }
        let unqualified = conditional
            || context.is_some_and(|c| c.conditional)
            || attrs.iter().any(|(attribute, _)| {
                CFG.is_match(attribute) && (symbol.is_none() || !CFG_TEST.is_match(attribute))
            });
        let limitation = match node.kind() {
            "use_wildcard" => Some("glob-import"),
            "macro_invocation" | "macro_definition" => Some("macro-expansion"),
            "attribute_item" if CFG.is_match(&text(input, node)) => Some("conditional-source"),
            "attribute_item" | "inner_attribute_item"
                if for_index
                    && matches!(
                        guard(input, node),
                        Some(Guard::Conditional | Guard::TestConfig)
                    ) =>
            {
                Some("conditional-source")
            }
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
        if let Some((nested, mut value)) = symbol {
            if let Some(context) = &mut context {
                context.test |= value["kind"] == "test";
                if context.conditional {
                    value["inheritedConditional"] = json!(true);
                }
                if context.test {
                    value["inheritedTest"] = json!(true);
                }
            }
            output.symbols.push(value);
            scope.push(nested);
        }
        pending.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child, scope.clone(), unqualified, context)),
        );
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RustSource {
    pub rel_path: String,
    pub source: String,
}

/// The ordinary index needs each symbol's effective cfg and test context,
/// including direct attributes and anonymous ancestors. Both flags can be
/// present. A conditional symbol remains unqualified even in a test.
pub fn extract_rust_for_index(files: &[RustSource]) -> Result<Value, Box<dyn std::error::Error>> {
    extract(files, true)
}

pub fn extract_rust(files: &[RustSource]) -> Result<Value, Box<dyn std::error::Error>> {
    extract(files, false)
}

fn extract(files: &[RustSource], for_index: bool) -> Result<Value, Box<dyn std::error::Error>> {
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
        collect(root, path, &input, &mut output, for_index);
    }
    Ok(json!({
        "symbols": output.symbols,
        "limitations": output.limitations,
        "queries": output.queries,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(files: &[(&str, &str)]) -> (Value, Value) {
        let sources = files
            .iter()
            .map(|(path, source)| RustSource {
                rel_path: (*path).into(),
                source: (*source).into(),
            })
            .collect::<Vec<_>>();
        let historical = extract_rust(&sources).unwrap();
        let index = extract_rust_for_index(&sources).unwrap();
        assert!(
            index["limitations"]
                .as_array()
                .unwrap()
                .iter()
                .all(|l| l["kind"] != "parse-error")
        );
        let mut stripped = index["symbols"].clone();
        for symbol in stripped.as_array_mut().unwrap() {
            for key in ["inheritedConditional", "inheritedTest"] {
                if let Some(flag) = symbol.as_object_mut().unwrap().remove(key) {
                    assert_eq!(flag, true);
                }
            }
        }
        assert_eq!(stripped, historical["symbols"]);
        (historical, index)
    }

    fn symbol<'a>(report: &'a Value, name: &str) -> &'a Value {
        report["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    }

    #[test]
    fn transmits_outer_context_through_blocks_without_inventing_owners() {
        let (historical, index) = compare(&[(
            "src/lib.rs",
            r#"
            #[cfg(any())] const _: () = {
                /// @risk hidden
                fn hidden() { forbidden(); }
            };
            #[cfg(test)] const _: () = { fn helper() {} };
            #[test] fn check() { fn child() {} }
            fn regular() { #[cfg(feature = "x")] { fn inside() { forbidden(); } } allowed(); }
        "#,
        )]);
        assert_eq!(historical["queries"].as_array().unwrap().len(), 1);
        assert_eq!(index["queries"], historical["queries"]);
        assert_eq!(index["limitations"], historical["limitations"]);
        assert_eq!(symbol(&index, "hidden")["scope"], json!([]));
        assert_eq!(symbol(&index, "hidden")["markers"][0]["slug"], "hidden");
        for name in ["hidden", "inside"] {
            assert_eq!(symbol(&index, name)["inheritedConditional"], true, "{name}");
        }
        for name in ["helper", "child"] {
            assert_eq!(symbol(&index, name)["inheritedTest"], true, "{name}");
        }
        assert_eq!(symbol(&index, "regular"), symbol(&historical, "regular"));
    }

    #[test]
    fn module_inner_context_is_local_and_unknown_cfg_dominates_test() {
        let (historical, index) = compare(&[(
            "src/lib.rs",
            r#"
            mod suite {
                #![cfg(test)]
                fn helper() {}
                mod gated {
                    #![cfg_attr(feature="x",allow(unused))]
                    use super::helper;
                    fn hidden() { helper(); }
                }
                fn after() {}
            }
            fn regular() { allowed(); }
        "#,
        )]);
        assert_eq!(historical["limitations"], json!([]));
        assert_eq!(historical["queries"].as_array().unwrap().len(), 3);
        for name in ["suite", "helper", "gated", "hidden", "after"] {
            assert_eq!(symbol(&index, name)["inheritedTest"], true, "{name}");
        }
        for name in ["gated", "hidden"] {
            assert_eq!(symbol(&index, name)["inheritedConditional"], true, "{name}");
        }
        assert!(
            symbol(&index, "after")
                .get("inheritedConditional")
                .is_none()
        );
        assert_eq!(symbol(&index, "regular"), symbol(&historical, "regular"));
        assert_eq!(index["queries"], json!([historical["queries"][2]]));
        assert_eq!(index["limitations"].as_array().unwrap().len(), 2);
        assert!(
            index["limitations"]
                .as_array()
                .unwrap()
                .iter()
                .all(|l| l["kind"] == "conditional-source")
        );
    }

    #[test]
    fn crate_inner_context_does_not_leak_between_files() {
        let (historical, index) = compare(&[
            ("a.rs", "#![cfg(any())]\nfn hidden() { forbidden(); }"),
            ("b.rs", "#![ cfg ( test ) ]\nmod nested { fn check() {} }"),
            ("c.rs", "fn ordinary() { allowed(); }"),
        ]);
        assert_eq!(historical["limitations"], json!([]));
        assert_eq!(historical["queries"].as_array().unwrap().len(), 2);
        assert_eq!(symbol(&index, "hidden")["inheritedConditional"], true);
        assert_eq!(symbol(&index, "check")["inheritedTest"], true);
        assert!(
            symbol(&index, "check")
                .get("inheritedConditional")
                .is_none()
        );
        assert_eq!(symbol(&index, "ordinary"), symbol(&historical, "ordinary"));
        assert_eq!(index["queries"], json!([historical["queries"][1]]));
        assert_eq!(index["limitations"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn direct_attributes_keep_their_text_and_are_classified_from_the_tree() {
        let (historical, index) = compare(&[(
            "src/lib.rs",
            r#"
            #[cfg /* optional */ (any())]
            fn hidden() { forbidden(); }
            #[cfg /* unit */ (test)]
            fn helper() {}
            #[cfg(t est)]
            fn unknown() { fn child() {} }
            #[cfg(test)]
            #[cfg(any())]
            fn both() { forbidden(); }
            #[test] fn check() {}
            #[test /* fixture */] fn decorated() { fn local() {} }
            #[doc = "cfg(any())"] fn regular() { allowed(); }
        "#,
        )]);
        assert_eq!(
            symbol(&index, "hidden")["attributes"],
            json!(["#[cfg /* optional */ (any())]"])
        );
        for name in ["hidden", "unknown", "child", "both"] {
            assert_eq!(symbol(&index, name)["inheritedConditional"], true, "{name}");
        }
        for name in ["helper", "both", "check", "decorated", "local"] {
            assert_eq!(symbol(&index, name)["inheritedTest"], true, "{name}");
        }
        assert!(symbol(&index, "unknown").get("inheritedTest").is_none());
        assert!(
            symbol(&index, "helper")
                .get("inheritedConditional")
                .is_none()
        );
        assert_eq!(symbol(&index, "regular"), symbol(&historical, "regular"));
        assert_eq!(index["queries"].as_array().unwrap().len(), 1);
        assert_eq!(index["queries"][0]["scope"], json!(["regular"]));
        assert_eq!(index["limitations"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn conditional_documentation_support_does_not_disable_the_crate() {
        let (_, index) = compare(&[
            (
                "a.rs",
                "#![cfg_attr(docsrs, feature(doc_cfg))]\npub mod de;",
            ),
            (
                "b.rs",
                "#![cfg_attr(all(doc, unix), feature(/* docs */doc_cfg),)]\nfn helper() {}",
            ),
            (
                "c.rs",
                "#![cfg_attr(doc, feature(doc_cfg), cfg(any()))]\nfn guarded() {}",
            ),
            (
                "d.rs",
                "#![cfg_attr(doc, cfg(any()), feature(doc_cfg))]\nfn first() {}",
            ),
            (
                "e.rs",
                "#![cfg_attr(doc, feature(doc_cfg, arbitrary))]\nfn other() {}",
            ),
            (
                "f.rs",
                "#![cfg_attr(doc, cfg_attr(unix, cfg(any())))]\nfn nested() {}",
            ),
        ]);
        for name in ["de", "helper"] {
            assert!(
                symbol(&index, name).get("inheritedConditional").is_none(),
                "{name}"
            );
        }
        for name in ["guarded", "first", "other", "nested"] {
            assert_eq!(symbol(&index, name)["inheritedConditional"], true, "{name}");
        }
    }

    #[test]
    fn a_long_comment_run_is_preserved_once_on_its_declaration() {
        let source = format!(
            "#[cfg(test)]\n{}/// @risk local\nfn helper() {{}}",
            "// doc\n".repeat(512)
        );
        let report = extract_rust_for_index(&[RustSource {
            rel_path: "src/lib.rs".into(),
            source,
        }])
        .unwrap();
        let helper = symbol(&report, "helper");
        assert_eq!(helper["attributes"].as_array().unwrap().len(), 514);
        assert_eq!(helper["markers"][0]["slug"], "local");
        assert_eq!(helper["inheritedTest"], true);
    }

    #[test]
    fn repeated_doc_attributes_keep_every_marker_on_the_owner() {
        let source = format!(
            "{}fn transfer() {{}}",
            "#[doc = \"@risk local\"]\n".repeat(512)
        );
        let report = extract_rust_for_index(&[RustSource {
            rel_path: "src/lib.rs".into(),
            source,
        }])
        .unwrap();
        let owner = symbol(&report, "transfer");
        let markers = owner["markers"].as_array().unwrap();
        assert_eq!(markers.len(), 512);
        for (i, marker) in markers.iter().enumerate() {
            assert_eq!(marker["range"]["startLine"], i + 1);
            assert_eq!(marker["slug"], "local");
        }
    }
}
