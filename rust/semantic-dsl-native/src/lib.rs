#![forbid(unsafe_code)]

mod parse;
mod target_binding;

pub use parse::parse_semantic_source;
use serde::Serialize;
use serde_json::{Value, json};
use target_binding::js_whitespace;
pub use target_binding::parse_target_binding_value;

const BLOCK_KINDS: &[&str] = &[
    "goal",
    "invariant",
    "decision",
    "assumption",
    "unknown",
    "change",
    "evidence",
];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RawBlock<'a> {
    kind: &'a str,
    id: &'a str,
    header_line: usize,
    fields: Vec<RawField<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_result: Option<Value>,
}

#[derive(Serialize)]
struct RawField<'a> {
    key: &'a str,
    value: &'a str,
    line: usize,
    column: usize,
}

struct Source<'a> {
    file: &'a str,
    line: usize,
    column: usize,
}

impl Source<'_> {
    fn field<'a>(&self, key: &'a str, value: &'a str) -> RawField<'a> {
        RawField {
            key,
            value,
            line: self.line,
            column: self.column,
        }
    }

    fn diagnostic(&self, severity: &str, message: impl AsRef<str>) -> Value {
        json!({
            "file": self.file, "line": self.line, "column": self.column,
            "severity": severity, "message": message.as_ref(),
        })
    }

    fn error(&self, message: impl AsRef<str>) -> Value {
        self.diagnostic("error", message)
    }
}

pub fn scan_semantic_blocks(
    lines: &[String],
    file: &str,
    consumed_line_indexes: &[usize],
) -> Value {
    let mut consumed = vec![false; lines.len()];
    for &index in consumed_line_indexes {
        if let Some(flag) = consumed.get_mut(index) {
            *flag = true;
        }
    }

    let mut diagnostics = Vec::new();
    let mut blocks = Vec::new();
    let mut in_block = false;
    let mut list_key = None;
    for (index, raw) in lines.iter().enumerate() {
        if consumed[index] {
            continue;
        }
        let trimmed = raw.trim_matches(js_whitespace);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            list_key = None;
            continue;
        }

        let content = raw.trim_start_matches([' ', '\t']);
        let indent = raw.len() - content.len();
        let source = Source {
            file,
            line: index + 1,
            column: indent + 1,
        };
        if raw.contains('\t') {
            let line_start = Source {
                column: 1,
                ..source
            };
            diagnostics.push(line_start.diagnostic(
                "warning",
                "tabs are not recommended for indentation; use spaces",
            ));
        }

        if indent == 0 {
            list_key = None;
            let header = scan_header(content, source, &mut diagnostics);
            in_block = header.is_some();
            blocks.extend(header);
            continue;
        }

        let Some(current) = blocks.last_mut().filter(|_| in_block) else {
            diagnostics.push(source.error("field outside of any block"));
            continue;
        };

        scan_field(content, source, current, &mut list_key, &mut diagnostics);
    }

    for block in &mut blocks {
        if block.kind == "change"
            && let Some(target) = block.fields.iter().find(|field| field.key == "target")
        {
            block.target_result = Some(parse_target_binding_value(target.value));
        }
    }
    json!({ "blocks": blocks, "diagnostics": diagnostics })
}

fn scan_header<'a>(
    content: &'a str,
    source: Source<'_>,
    diagnostics: &mut Vec<Value>,
) -> Option<RawBlock<'a>> {
    let (kind, id) = content
        .split_once(js_whitespace)
        .map_or((content, ""), |(kind, rest)| {
            (kind, rest.trim_matches(js_whitespace))
        });
    if !BLOCK_KINDS.contains(&kind) {
        diagnostics.push(source.error(format!(
            "unknown block kind \"{kind}\" (expected one of goal, invariant, decision, assumption, unknown, change, evidence)"
        )));
        return None;
    }
    let id_source = Source {
        column: kind.len() + 2,
        ..source
    };
    if id.is_empty() {
        diagnostics.push(id_source.error(format!("{kind} block is missing an id")));
        return None;
    }
    let inferred = id.split_once('.').map(|(prefix, _)| {
        if prefix == "proof" {
            "evidence"
        } else {
            prefix
        }
    });
    if let Some(inferred) = inferred.filter(|prefix| BLOCK_KINDS.contains(prefix))
        && inferred != kind
    {
        diagnostics.push(id_source.diagnostic(
            "warning",
            format!("id \"{id}\" has a \"{inferred}\" prefix but the block is \"{kind}\""),
        ));
    }
    Some(RawBlock {
        kind,
        id,
        header_line: id_source.line,
        fields: Vec::new(),
        target_result: None,
    })
}

fn scan_field<'a>(
    content: &'a str,
    source: Source<'_>,
    current: &mut RawBlock<'a>,
    list_key: &mut Option<&'a str>,
    diagnostics: &mut Vec<Value>,
) {
    if let Some(item) = content.strip_prefix('-') {
        let item = item.trim_matches(js_whitespace);
        match *list_key {
            None => diagnostics.push(source.error("list item has no preceding key")),
            Some(key) if !item.is_empty() => current.fields.push(source.field(key, item)),
            Some(_) => {}
        }
        return;
    }

    *list_key = None;
    if current.kind == "change"
        && (content == "target" || content.starts_with("target ") || content.starts_with("target:"))
    {
        if let Some(target) = content.strip_prefix("target ") {
            current
                .fields
                .push(source.field("target", target.trim_matches(js_whitespace)));
        } else {
            diagnostics.push(json!({
                "file": source.file, "line": source.line, "column": source.column,
                "severity": "error", "code": "CHANGE_TARGET_INVALID",
                "message": "target binding must use \"target <safe-id> <positive revision> <sha256:...>\""
            }));
        }
        return;
    }

    let Some((key, value)) = content.split_once(':') else {
        diagnostics.push(source.error(format!("expected \"key: value\", got \"{content}\"")));
        return;
    };
    let key = key.trim_matches(js_whitespace);
    let value = value.trim_matches(js_whitespace);
    let scalar = matches!(
        key,
        "statement" | "rule" | "status" | "provenance" | "appliesAtLevel"
    );
    if value.is_empty() {
        if scalar {
            diagnostics.push(source.error(format!("\"{key}\" needs a value")));
        } else {
            *list_key = Some(key);
        }
        return;
    }

    let inline_list = value
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'));
    if let Some(inner) = inline_list.filter(|_| !scalar) {
        current.fields.extend(
            inner
                .split(',')
                .map(|item| item.trim_matches(js_whitespace))
                .filter(|item| !item.is_empty())
                .map(|item| source.field(key, item)),
        );
    } else {
        current.fields.push(source.field(key, value));
    }
}
