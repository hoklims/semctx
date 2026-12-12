mod facts;
pub use facts::document_facts;
mod projection;
pub use projection::{DocumentProjectionError, project_documents};

use regex::Regex;
use serde::Serialize;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::LazyLock;

const JS_WHITESPACE: &str =
    r"[\u0009-\u000D\u0020\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000\uFEFF]";

static HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?:^|[\r\n\u2028\u2029])#{JS_WHITESPACE}+([^\r\n\u2028\u2029]+)"
    ))
    .expect("valid heading expression")
});

static DECIMAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^-?[0-9]+(\.[0-9]+)?$").expect("valid decimal expression"));

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedDocument {
    pub rel_path: String,
    pub title: String,
    #[serde(rename = "type")]
    pub document_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounded_context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub deprecated: bool,
    pub capabilities: Vec<String>,
    pub invariants: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    pub contradicts: Vec<String>,
    pub frontmatter_end_line: usize,
}

enum FrontmatterValue<'a> {
    Text(&'a str),
    Boolean(bool),
    Number(f64),
    List(Vec<String>),
}

impl FrontmatterValue<'_> {
    fn into_string(self) -> String {
        match self {
            Self::Text(text) => text.to_owned(),
            Self::Boolean(value) => value.to_string(),
            Self::Number(value) => ryu_js::Buffer::new().format(value).to_owned(),
            Self::List(items) => items.join(","),
        }
    }
}

fn is_js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

fn normalize_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    match path.strip_prefix("./") {
        Some(relative) => relative.to_owned(),
        None => path,
    }
}

fn scalar(raw: &str) -> FrontmatterValue<'_> {
    let value = raw.trim_matches(is_js_whitespace);
    let value = value.strip_prefix(['\'', '"']).unwrap_or(value);
    let value = value.strip_suffix(['\'', '"']).unwrap_or(value);
    match value {
        "true" => FrontmatterValue::Boolean(true),
        "false" => FrontmatterValue::Boolean(false),
        value if DECIMAL.is_match(value) => match value.parse() {
            Ok(number) => FrontmatterValue::Number(number),
            Err(_) => FrontmatterValue::Text(value),
        },
        value => FrontmatterValue::Text(value),
    }
}

fn frontmatter_value(raw: &str) -> FrontmatterValue<'_> {
    let value = raw.trim_matches(is_js_whitespace);
    if let Some(inner) = value
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
    {
        let inner = inner.trim_matches(is_js_whitespace);
        let items = if inner.is_empty() {
            Vec::new()
        } else {
            inner
                .split(',')
                .map(|item| scalar(item).into_string())
                .collect()
        };
        FrontmatterValue::List(items)
    } else {
        scalar(value)
    }
}

struct Frontmatter<'a> {
    data: BTreeMap<&'a str, FrontmatterValue<'a>>,
    body: Cow<'a, str>,
    body_start_line: usize,
}

fn frontmatter(source: &str) -> Option<Frontmatter<'_>> {
    if !source.starts_with("---") {
        return None;
    }
    let mut lines = source
        .split_inclusive('\n')
        .chain(source.ends_with('\n').then_some(""))
        .enumerate()
        .map(|(index, line)| {
            let text = line
                .strip_suffix('\n')
                .map_or(line, |line| line.strip_suffix('\r').unwrap_or(line));
            (index, text)
        });
    let delimiter = |line: &str| line.trim_end_matches(is_js_whitespace) == "---";
    if !lines.next().is_some_and(|(_, line)| delimiter(line)) {
        return None;
    }
    let mut data = BTreeMap::new();
    while let Some((index, line)) = lines.next() {
        if delimiter(line) {
            return Some(Frontmatter {
                data,
                body: Cow::Owned(lines.map(|(_, text)| text).collect::<Vec<_>>().join("\n")),
                body_start_line: index + 2,
            });
        }
        if let Some((key, raw)) = line.split_once(':') {
            let key = key.trim_matches(is_js_whitespace);
            if !key.is_empty() {
                data.insert(key, frontmatter_value(raw));
            }
        }
    }
    None
}

pub fn extract_document(path: &str, content: &str) -> ExtractedDocument {
    let Frontmatter {
        mut data,
        body,
        body_start_line,
    } = frontmatter(content).unwrap_or(Frontmatter {
        data: BTreeMap::new(),
        body: Cow::Borrowed(content),
        body_start_line: 1,
    });
    let title = body
        .contains('#')
        .then(|| HEADING.captures(&body))
        .flatten()
        .and_then(|capture| capture.get(1))
        .map_or_else(
            || path.to_owned(),
            |heading| heading.as_str().trim_matches(is_js_whitespace).to_owned(),
        );
    let text = |key| match data.get(key) {
        Some(FrontmatterValue::Text(text)) => Some((*text).to_owned()),
        _ => None,
    };
    let status = text("status");
    let deprecated = status.as_deref() == Some("deprecated")
        || matches!(
            data.get("deprecated"),
            Some(FrontmatterValue::Boolean(true))
        );
    let bounded_context = text("boundedContext");
    let document_type = text("type").unwrap_or_else(|| "doc".to_owned());
    let decision = text("decision");
    let mut strings = |key| match data.remove(key) {
        None => Vec::new(),
        Some(FrontmatterValue::List(values)) => values,
        Some(value) => vec![value.into_string()],
    };
    ExtractedDocument {
        rel_path: normalize_path(path),
        title,
        document_type,
        bounded_context,
        status,
        deprecated,
        capabilities: strings("capabilities"),
        invariants: strings("invariants"),
        decision,
        contradicts: strings("contradicts")
            .iter()
            .map(|path| normalize_path(path))
            .collect(),
        frontmatter_end_line: body_start_line,
    }
}
