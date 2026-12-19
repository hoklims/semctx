//! Workspace evidence for explicitly partial, ordinary captured inputs.
use super::{Result, text};
use crate::CapturedSources;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// Resolve only direct paths and one-level child globs against the captured
// manifests. A declaration must never trigger another filesystem walk.
fn member_pattern(
    root: &str,
    path: &str,
    field: &str,
    index: usize,
    pattern: &str,
) -> Result<(String, bool, Value)> {
    // Resolve package.json and pnpm-workspace.yaml relative prefixes without
    // rewriting the evidence or accepting parent traversal, absolute paths or
    // unsupported globs.
    let relative = if matches!(field, "workspaces" | "workspaces.packages" | "packages") {
        pattern.strip_prefix("./").unwrap_or(pattern)
    } else {
        pattern
    };
    let base = relative.strip_suffix("/*").unwrap_or(relative);
    if base.contains([
        '*', '!', '?', '[', ']', '{', '}', '(', ')', '|', '\\', ':', '\0', '\r', '\n',
    ]) || base.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(format!("unsupported workspace pattern: {pattern}"));
    }
    let base = if root == "." {
        base.to_owned()
    } else {
        format!("{root}/{base}")
    };
    Ok((
        base,
        pattern.ends_with("/*"),
        json!({"manifestPath":path,"field":format!("{field}[{index}]"),"value":pattern}),
    ))
}

// An exclusion suppresses declarations from one manifest only. It never
// removes a package's own name or an independent declaration elsewhere.
#[derive(Default)]
struct Declarations {
    owner: String,
    members: Vec<(String, bool, Value)>,
    excluded: BTreeSet<String>,
    excluded_children: BTreeSet<String>,
}

impl Declarations {
    #[cfg(feature = "partial-index")]
    fn apply_exclusions(
        &mut self,
        root: &str,
        path: &str,
        field: &str,
        value: &toml::Value,
        sensitive: bool,
        diagnostics: &mut Vec<Value>,
    ) {
        let Some(list) = value.as_array() else {
            self.members.clear();
            diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[root],
                "message":"Invalid workspace exclusion list",
                "evidence":[{"manifestPath":path,"field":field,"value":"expected an array of strings"}]}));
            return;
        };
        for (i, item) in list.iter().enumerate() {
            let pattern = item.as_str();
            let parsed = pattern.and_then(|p| {
                member_pattern(root, path, field, i, p.strip_prefix("./").unwrap_or(p)).ok()
            });
            let Some((base, glob, _)) = parsed else {
                // A single unknown exclusion could apply to any member.
                self.members.clear();
                diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[root],
                    "message":"Unsupported workspace exclusion",
                    "evidence":[{"manifestPath":path,"field":format!("{field}[{i}]"),
                        "value":pattern.unwrap_or("expected a string")}]}));
                continue;
            };
            let targets = if glob {
                &mut self.excluded_children
            } else {
                &mut self.excluded
            };
            targets.insert(if sensitive { base } else { base.to_lowercase() });
        }
    }

    fn excludes(&self, key: &str) -> bool {
        self.excluded.contains(key)
            || key
                .rsplit_once('/')
                .is_some_and(|(directory, _)| self.excluded_children.contains(directory))
    }
}

// Workspace identities and Rust target eligibility are independent. The
// former needs a named package (or a virtual workspace declaring members).
// The latter checks package version, edition and target ownership separately.
#[cfg(feature = "partial-index")]
fn cargo_members<'a>(
    value: &'a toml::Table,
    identity: Option<&str>,
) -> std::result::Result<&'a [toml::Value], (&'static str, &'static str)> {
    if value.contains_key("package") && identity.is_none() {
        return Err(("package.name", "Missing Cargo package name"));
    }
    let Some(workspace) = value.get("workspace") else {
        return if identity.is_some() {
            Ok(&[])
        } else {
            Err(("manifest", "Missing Cargo package or workspace"))
        };
    };
    let workspace = workspace
        .as_table()
        .ok_or(("workspace", "Invalid Cargo workspace"))?;
    let Some(members) = workspace.get("members") else {
        return Ok(&[]);
    };
    members
        .as_array()
        .filter(|items| items.iter().all(toml::Value::is_str))
        .map(Vec::as_slice)
        .ok_or(("workspace.members", "Invalid Cargo workspace members"))
}

#[cfg(feature = "partial-index")]
fn uv_members(
    workspace: Option<&toml::Value>,
) -> std::result::Result<&[toml::Value], (&'static str, &'static str)> {
    let Some(uv_workspace) = workspace else {
        return Ok(&[]);
    };
    let table = uv_workspace
        .as_table()
        .ok_or(("tool.uv.workspace", "Invalid uv workspace table"))?;
    let Some(members) = table.get("members") else {
        return Ok(&[]);
    };
    members
        .as_array()
        .filter(|items| items.iter().all(toml::Value::is_str))
        .map(Vec::as_slice)
        .ok_or(("tool.uv.workspace.members", "Invalid uv workspace members"))
}

#[cfg(feature = "partial-index")]
fn collect_toml_members(
    root: &str,
    path: &str,
    field: &str,
    members: &[toml::Value],
    patterns: &mut Vec<(String, bool, Value)>,
    diagnostics: &mut Vec<Value>,
) -> Result<()> {
    let expected = members.len();
    for (i, item) in members.iter().enumerate() {
        let pattern = item.as_str().ok_or("invalid workspace member")?;
        match member_pattern(root, path, field, i, pattern) {
            Ok(record) => patterns.push(record),
            Err(message) => diagnostics.push(json!({
                "code": "AMBIGUOUS_LAYOUT",
                "roots": [pattern],
                "message": message,
                "evidence": [{"manifestPath": path, "field": format!("{field}[{i}]"), "value": pattern}]
            })),
        }
    }
    if patterns.len() != expected {
        patterns.clear();
    }
    Ok(())
}

fn strip_yaml_comment(line: &str) -> Result<&str> {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        match quote {
            Some(b'"') => {
                if bytes[i] == b'\\' {
                    i += 1;
                } else if bytes[i] == b'"' {
                    quote = None;
                }
            }
            Some(b'\'') => {
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 1;
                    } else {
                        quote = None;
                    }
                }
            }
            None => match bytes[i] {
                b'"' | b'\''
                    if i == 0
                        || matches!(bytes[i - 1], b' ' | b'\t' | b':' | b',' | b'[' | b'{') =>
                {
                    quote = Some(bytes[i]);
                }
                b'#' if i == 0 || matches!(bytes[i - 1], b' ' | b'\t') => {
                    return Ok(&line[..i]);
                }
                _ => {}
            },
            Some(_) => {}
        }
        i += 1;
    }
    if quote.is_some() {
        return Err("Unterminated string in pnpm-workspace.yaml".into());
    }
    Ok(line)
}

fn is_yaml_non_string_literal(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "null" | "~" | "true" | "false" | ".inf" | "+.inf" | "-.inf" | ".nan"
    ) || lower
        .strip_prefix("0x")
        .is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        || lower
            .strip_prefix("0o")
            .is_some_and(|oct| !oct.is_empty() && oct.bytes().all(|b| matches!(b, b'0'..=b'7')))
        || text.parse::<i64>().is_ok()
        || text.parse::<f64>().is_ok()
}

fn parse_yaml_scalar(raw: &str) -> Result<String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("Empty workspace pattern in pnpm-workspace.yaml".into());
    }
    if text.starts_with('"') {
        return serde_json::from_str::<String>(text)
            .map_err(|_| "Invalid quoted string in pnpm-workspace.yaml".into());
    }
    if let Some(inner) = text.strip_prefix('\'') {
        let Some(inner) = inner.strip_suffix('\'') else {
            return Err("Invalid single-quoted string in pnpm-workspace.yaml".into());
        };
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\'' {
                if chars.next_if_eq(&'\'').is_some() {
                    out.push('\'');
                } else {
                    return Err("Invalid single-quoted string in pnpm-workspace.yaml".into());
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }
    let nested_or_doc_marker = matches!(text, "-" | "---" | "...")
        || text.starts_with("- ")
        || text.starts_with("-\t")
        || text.starts_with("--- ")
        || text.starts_with("---\t")
        || text.starts_with("... ")
        || text.starts_with("...\t");
    if nested_or_doc_marker
        || text.starts_with([
            '&', '*', '!', '%', '@', '`', '[', ']', '{', '}', '|', '>', '?', ',',
        ])
        || text.contains(['"', '\'', '\t'])
        || text.contains(": ")
        || text.contains(":\t")
        || text.ends_with(':')
        || is_yaml_non_string_literal(text)
    {
        return Err(format!(
            "Unsupported YAML scalar in pnpm-workspace.yaml: {text}"
        ));
    }
    Ok(text.to_owned())
}

fn parse_yaml_flow_list(raw: &str) -> Result<Vec<String>> {
    let inner = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or("Invalid inline packages list in pnpm-workspace.yaml")?;
    if inner.trim().is_empty() {
        return Ok(Vec::new());
    }
    let bytes = inner.as_bytes();
    let mut items = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        match quote {
            Some(b'"') => {
                if bytes[i] == b'\\' {
                    i += 1;
                } else if bytes[i] == b'"' {
                    quote = None;
                }
            }
            Some(b'\'') => {
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 1;
                    } else {
                        quote = None;
                    }
                }
            }
            None => match bytes[i] {
                b'"' | b'\'' => {
                    if !inner[start..i].trim().is_empty() {
                        return Err(
                            "Unexpected quote inside unquoted scalar in pnpm-workspace.yaml".into(),
                        );
                    }
                    quote = Some(bytes[i]);
                }
                b'[' | b']' | b'{' | b'}' => {
                    return Err("Unsupported nested flow syntax in pnpm-workspace.yaml".into());
                }
                b',' => {
                    items.push(parse_yaml_scalar(&inner[start..i])?);
                    start = i + 1;
                }
                _ => {}
            },
            Some(_) => {}
        }
        i += 1;
    }
    if quote.is_some() {
        return Err("Unterminated string in pnpm-workspace.yaml".into());
    }
    items.push(parse_yaml_scalar(&inner[start..])?);
    Ok(items)
}

fn check_sibling_quote_end(bytes: &[u8], i: usize) -> Result<()> {
    if let Some(&next) = bytes.get(i + 1)
        && !matches!(next, b' ' | b':' | b',' | b']' | b'}')
    {
        return Err("Invalid quoted scalar in pnpm-workspace.yaml".into());
    }
    Ok(())
}

fn validate_sibling_yaml(text: &str, flow_stack: &mut Vec<u8>) -> Result<()> {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let byte = bytes[i];
        if quote == Some(b'"') {
            if byte == b'\\' {
                i += 1;
            } else if byte == b'"' {
                quote = None;
                check_sibling_quote_end(bytes, i)?;
            }
            i += 1;
            continue;
        }
        if quote == Some(b'\'') {
            if byte == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    i += 1;
                } else {
                    quote = None;
                    check_sibling_quote_end(bytes, i)?;
                }
            }
            i += 1;
            continue;
        }
        if byte == b'\t' {
            return Err("Unsupported tab character in pnpm-workspace.yaml".into());
        }
        let at_token_start = i == 0 || matches!(bytes[i - 1], b' ' | b':' | b',' | b'[' | b'{');
        match byte {
            b'"' | b'\'' => {
                if !at_token_start {
                    return Err("Unexpected quote in pnpm-workspace.yaml".into());
                }
                quote = Some(byte);
            }
            b'[' => flow_stack.push(b']'),
            b'{' => flow_stack.push(b'}'),
            b']' | b'}' if flow_stack.pop() != Some(byte) => {
                return Err("Unbalanced flow syntax in pnpm-workspace.yaml".into());
            }
            b'&' if at_token_start => {
                return Err("Unsupported YAML anchor in pnpm-workspace.yaml".into());
            }
            b'*' if at_token_start => {
                return Err("Unsupported YAML alias in pnpm-workspace.yaml".into());
            }
            b'!' if at_token_start => {
                return Err("Unsupported YAML tag in pnpm-workspace.yaml".into());
            }
            b'|' | b'>' if at_token_start => {
                return Err("Unsupported YAML block scalar in pnpm-workspace.yaml".into());
            }
            b'<' if at_token_start
                && bytes[i..].starts_with(b"<<")
                && matches!(bytes.get(i + 2), None | Some(b':' | b' ')) =>
            {
                return Err("Unsupported YAML merge key in pnpm-workspace.yaml".into());
            }
            _ => {}
        }
        i += 1;
    }
    if quote.is_some() {
        return Err("Unterminated string in pnpm-workspace.yaml".into());
    }
    Ok(())
}

// Parse only the modeled `packages:` string list from pnpm-workspace.yaml.
// Unmodeled YAML syntax (anchors, aliases, multi-document streams, block
// scalars, nested mappings/lists, or non-string entries) fails closed.
fn pnpm_workspace_members(contents: &str) -> Result<Vec<String>> {
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    if contents
        .bytes()
        .any(|b| b == 0 || (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r')))
    {
        return Err("Invalid control character in pnpm-workspace.yaml".into());
    }
    let mut found_packages = false;
    let mut in_packages = false;
    let mut packages_indent: Option<usize> = None;
    let mut has_flow_packages = false;
    let mut in_other_key = false;
    let mut sibling_flow_stack = Vec::new();
    let mut seen_content = false;
    let mut ended = false;
    let mut items = Vec::new();

    for raw_line in contents.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with('\t') {
            return Err("Unsupported tab indentation in pnpm-workspace.yaml".into());
        }
        let stripped = strip_yaml_comment(line)?.trim_end();
        if stripped.trim().is_empty() {
            continue;
        }
        if ended {
            return Err("Unsupported multi-document pnpm-workspace.yaml".into());
        }
        let trimmed = stripped.trim();
        if trimmed == "---" || trimmed.starts_with("--- ") {
            if seen_content || trimmed != "---" {
                return Err("Unsupported multi-document pnpm-workspace.yaml".into());
            }
            seen_content = true;
            continue;
        }
        if trimmed == "..." {
            if !sibling_flow_stack.is_empty() {
                return Err("Unclosed flow syntax in pnpm-workspace.yaml".into());
            }
            ended = true;
            in_packages = false;
            in_other_key = false;
            continue;
        }
        seen_content = true;
        let indent = stripped.bytes().take_while(|&b| b == b' ').count();
        let rest = &stripped[indent..];
        if rest.starts_with('\t') {
            return Err("Unsupported tab indentation in pnpm-workspace.yaml".into());
        }
        if in_other_key && !sibling_flow_stack.is_empty() {
            validate_sibling_yaml(rest, &mut sibling_flow_stack)?;
            continue;
        }
        let is_seq_item = rest == "-" || rest.starts_with("- ");
        if indent == 0 && !(in_packages && is_seq_item) {
            in_packages = false;
            in_other_key = false;
            let Some((key, value)) = rest
                .split_once(": ")
                .or_else(|| rest.strip_suffix(':').map(|k| (k, "")))
            else {
                return Err("Invalid pnpm-workspace.yaml syntax".into());
            };
            let key = key.trim();
            if key.is_empty()
                || key == "<<"
                || key.starts_with(['&', '*', '?', '-', '[', '{', '!', '%', '@', '`'])
                || key.contains(['"', '\'', '\t'])
            {
                return Err("Unsupported YAML key in pnpm-workspace.yaml".into());
            }
            if key == "packages" {
                if found_packages {
                    return Err("Duplicate packages key in pnpm-workspace.yaml".into());
                }
                found_packages = true;
                let value = value.trim();
                if value.is_empty() {
                    in_packages = true;
                    packages_indent = None;
                } else if value.starts_with('[') && value.ends_with(']') {
                    items = parse_yaml_flow_list(value)?;
                    has_flow_packages = true;
                } else {
                    return Err(
                        "Invalid pnpm-workspace.yaml packages value; expected a list of strings"
                            .into(),
                    );
                }
            } else {
                let value = value.trim();
                if !value.is_empty() {
                    validate_sibling_yaml(value, &mut sibling_flow_stack)?;
                }
                in_other_key = true;
            }
            continue;
        }
        if in_packages {
            if !rest.starts_with("- ") {
                return Err(
                    "Unsupported pnpm-workspace.yaml packages entry; expected '- <pattern>'".into(),
                );
            }
            match packages_indent {
                None => packages_indent = Some(indent),
                Some(expected) if expected == indent => {}
                Some(_) => {
                    return Err("Inconsistent indentation in pnpm-workspace.yaml packages".into());
                }
            }
            items.push(parse_yaml_scalar(&rest[2..])?);
        } else if in_other_key {
            validate_sibling_yaml(rest, &mut sibling_flow_stack)?;
        } else {
            return Err("Invalid indentation in pnpm-workspace.yaml".into());
        }
    }
    if !sibling_flow_stack.is_empty() {
        return Err("Unclosed flow syntax in pnpm-workspace.yaml".into());
    }
    if !found_packages {
        return Err("Missing packages list in pnpm-workspace.yaml".into());
    }
    if !has_flow_packages && packages_indent.is_none() {
        return Err("Empty packages key in pnpm-workspace.yaml; expected a list of strings".into());
    }
    Ok(items)
}

// Validate the full list before using any declaration or package identity.
// A malformed list invalidates its root. Unsupported patterns can affect
// every sibling declaration, so the caller checks the list as a whole.
fn package_members(value: Option<&Value>) -> Option<(&'static str, Vec<&str>)> {
    let Some(value) = value else {
        return Some(("workspaces", Vec::new()));
    };
    let (field, list) = if let Some(list) = value.as_array() {
        ("workspaces", list)
    } else {
        ("workspaces.packages", value.get("packages")?.as_array()?)
    };
    let patterns = list.iter().map(Value::as_str).collect::<Option<Vec<_>>>()?;
    Some((field, patterns))
}

pub(super) fn layout(sources: &CapturedSources) -> Result<Value> {
    let mut packages = BTreeMap::new();
    let mut malformed = BTreeSet::new();
    let mut conflicts = BTreeSet::new();
    let mut declarations = Vec::new();
    let mut candidates = Vec::new();
    let mut diagnostics = Vec::new();
    for (path, contents) in &sources.files {
        let path = Path::new(path);
        let leaf = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid captured path")?;
        if !matches!(
            leaf,
            "package.json" | "pnpm-workspace.yaml" | "pyproject.toml" | "Cargo.toml"
        ) {
            continue;
        }
        let path = path
            .strip_prefix(sources.root())
            .map_err(|e| e.to_string())?
            .to_str()
            .ok_or("invalid package path")?
            .replace('\\', "/");
        let root = path.rsplit_once('/').map_or(".", |(parent, _)| parent);
        let mut group = Declarations {
            owner: root.to_owned(),
            ..Declarations::default()
        };
        let patterns = &mut group.members;
        if leaf == "pnpm-workspace.yaml" {
            let list = match pnpm_workspace_members(contents) {
                Ok(list) => list,
                Err(message) => {
                    malformed.insert(root.to_owned());
                    diagnostics.push(json!({
                        "code": "AMBIGUOUS_LAYOUT",
                        "roots": [root],
                        "message": message,
                        "evidence": [{"manifestPath": path, "field": "packages", "value": message}]
                    }));
                    continue;
                }
            };
            let expected = list.len();
            for (i, pattern) in list.into_iter().enumerate() {
                match member_pattern(root, &path, "packages", i, &pattern) {
                    Ok(record) => patterns.push(record),
                    Err(message) => {
                        diagnostics.push(json!({
                            "code": "AMBIGUOUS_LAYOUT",
                            "roots": [pattern],
                            "message": message,
                            "evidence": [{"manifestPath": path, "field": format!("packages[{i}]"), "value": pattern}]
                        }));
                    }
                }
            }
            if !patterns.is_empty() && patterns.len() == expected {
                declarations.push(group);
            }
            continue;
        }
        #[cfg(feature = "partial-index")]
        if matches!(leaf, "Cargo.toml" | "pyproject.toml") {
            let Ok(value) = contents.parse::<toml::Table>() else {
                malformed.insert(root.to_owned());
                diagnostics.push(json!({
                    "code": "AMBIGUOUS_LAYOUT",
                    "roots": [root],
                    "message": "Unreadable project manifest",
                    "evidence": [{"manifestPath": path, "field": "manifest", "value": "invalid TOML"}]
                }));
                continue;
            };
            let section = if leaf == "Cargo.toml" {
                "package"
            } else {
                "project"
            };
            let identity = value
                .get(section)
                .and_then(|t| t.get("name"))
                .and_then(toml::Value::as_str)
                .filter(|s| !s.trim().is_empty());
            // A virtual uv workspace need not provide a project name. An
            // explicitly malformed identity must never resolve a collision.
            if leaf == "pyproject.toml"
                && let Some(project) = value.get("project")
                && (!project.is_table() || (project.get("name").is_some() && identity.is_none()))
            {
                malformed.insert(root.to_owned());
                let field = if project.is_table() {
                    "project.name"
                } else {
                    "project"
                };
                diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[root],
                    "message":"Invalid Python project identity",
                    "evidence":[{"manifestPath":path,"field":field,"value":"invalid project identity"}]}));
                continue;
            }
            if leaf == "Cargo.toml" {
                let members = match cargo_members(&value, identity) {
                    Ok(members) => members,
                    Err((field, message)) => {
                        malformed.insert(root.to_owned());
                        diagnostics.push(json!({
                            "code": "AMBIGUOUS_LAYOUT",
                            "roots": [root],
                            "message": message,
                            "evidence": [{"manifestPath": path, "field": field, "value": message}]
                        }));
                        continue;
                    }
                };
                collect_toml_members(
                    root,
                    &path,
                    "workspace.members",
                    members,
                    patterns,
                    &mut diagnostics,
                )?;
            }
            let (workspace, exclusion_field) = if leaf == "Cargo.toml" {
                (value.get("workspace"), "workspace.exclude")
            } else {
                (
                    value
                        .get("tool")
                        .and_then(|t| t.get("uv"))
                        .and_then(|uv| uv.get("workspace")),
                    "tool.uv.workspace.exclude",
                )
            };
            // A virtual uv workspace can declare members without a project name.
            // Emit non-fatal AMBIGUOUS_LAYOUT diagnostics for invalid or unsupported
            // member lists instead of aborting indexing for the whole repository.
            if leaf == "pyproject.toml" {
                let members = match uv_members(workspace) {
                    Ok(members) => members,
                    Err((field, message)) => {
                        malformed.insert(root.to_owned());
                        diagnostics.push(json!({
                            "code": "AMBIGUOUS_LAYOUT",
                            "roots": [root],
                            "message": message,
                            "evidence": [{"manifestPath": path, "field": field, "value": message}]
                        }));
                        continue;
                    }
                };
                collect_toml_members(
                    root,
                    &path,
                    "tool.uv.workspace.members",
                    members,
                    patterns,
                    &mut diagnostics,
                )?;
            }
            if let Some(name) = identity {
                let evidence =
                    json!({"manifestPath":path,"field":format!("{section}.name"),"value":name});
                register(&mut packages, &mut conflicts, root, name, evidence);
            }
            if let Some(exclude) = workspace.and_then(|table| table.get("exclude")) {
                group.apply_exclusions(
                    root,
                    &path,
                    exclusion_field,
                    exclude,
                    sources.case_sensitive,
                    &mut diagnostics,
                );
            }
            if !group.members.is_empty() {
                declarations.push(group);
            }
            continue;
        }
        if leaf != "package.json" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Map<String, Value>>(contents) else {
            malformed.insert(root.to_owned());
            diagnostics.push(json!({
                "code": "AMBIGUOUS_LAYOUT",
                "roots": [root],
                "message": "Unreadable package manifest",
                "evidence": [{"manifestPath": path, "field": "manifest", "value": "invalid JSON"}]
            }));
            continue;
        };
        let Some((field, list)) = package_members(value.get("workspaces")) else {
            malformed.insert(root.to_owned());
            diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[root],
                "message":"Invalid package workspace list",
                "evidence":[{"manifestPath":path,"field":"workspaces","value":"expected an array of strings"}]}));
            continue;
        };
        if let Some(name) = value.get("name") {
            let Some(identity) = name.as_str().filter(|n| !n.trim().is_empty()) else {
                malformed.insert(root.to_owned());
                diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[root],
                    "message":"Invalid package identity",
                    "evidence":[{"manifestPath":path,"field":"name","value":"expected a non-empty string"}]}));
                continue;
            };
            let evidence = json!({"manifestPath":path,"field":"name","value":identity});
            register(&mut packages, &mut conflicts, root, identity, evidence);
        }
        // A partial list could select one of several equally named roots.
        // Retain every diagnostic, but only use a fully understood list.
        let expected = list.len();
        for (i, pattern) in list.into_iter().enumerate() {
            match member_pattern(root, &path, field, i, pattern) {
                Ok(record) => patterns.push(record),
                Err(message) => {
                    diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[pattern],"message":message,
                        "evidence":[{"manifestPath":path,"field":format!("{field}[{i}]"),"value":pattern}]}));
                }
            }
        }
        if !patterns.is_empty() && patterns.len() == expected {
            declarations.push(group);
        }
    }
    for root in malformed {
        packages.remove(&root);
    }
    for root in conflicts {
        if let Some((_, evidence)) = packages.remove(&root) {
            diagnostics.push(json!({"code":"AMBIGUOUS_LAYOUT","roots":[root],
                "message":"Different package names at one root","evidence":evidence}));
        }
    }
    let mut groups = BTreeMap::<String, Vec<String>>::new();
    // A declaration selects a root, not a language. Resolve the one
    // unambiguous identity at that root across the captured manifests.
    let mut declared = BTreeSet::new();
    for group in &declarations {
        if packages.contains_key(&group.owner) {
            declared.insert(group.owner.clone());
        }
    }
    for (root, (identity, evidence)) in &mut packages {
        let folded;
        let key = if sources.case_sensitive {
            root.as_str()
        } else {
            folded = root.to_lowercase();
            folded.as_str()
        };
        for (base, glob, record) in declarations
            .iter()
            .filter(|group| !group.excludes(key))
            .flat_map(|group| &group.members)
        {
            if (!glob && base == root)
                || (*glob
                    && root
                        .rsplit_once('/')
                        .is_some_and(|(directory, _)| directory == base))
            {
                declared.insert(root.clone());
                evidence.push(record.clone());
            }
        }
        if root
            .rsplit_once('/')
            .is_some_and(|(directory, _)| matches!(directory, "apps" | "packages"))
        {
            candidates.push(json!({"root":root,"reason":"conventional-directory"}));
        }
        evidence.sort_by(|a, b| a["manifestPath"].as_str().cmp(&b["manifestPath"].as_str()));
        groups
            .entry(identity.clone())
            .or_default()
            .push(root.clone());
    }
    let mut ignored = BTreeSet::new();
    for (name, roots) in groups.iter().filter(|(_, r)| r.len() > 1) {
        let members = roots
            .iter()
            .filter(|r| declared.contains(*r))
            .collect::<Vec<_>>();
        let mut evidence = roots
            .iter()
            .flat_map(|r| packages[r].1.iter().cloned())
            .collect::<Vec<_>>();
        evidence.sort_by(|a, b| a["manifestPath"].as_str().cmp(&b["manifestPath"].as_str()));
        let mut losers = roots.clone();
        let message = if let [member] = members.as_slice() {
            losers.retain(|root| root != *member);
            format!(
                "Workspace identity '{name}' is claimed at multiple roots; the declared workspace member '{member}' keeps it."
            )
        } else {
            format!("Workspace identity '{name}' is ambiguous.")
        };
        diagnostics.push(
            json!({"code":"AMBIGUOUS_LAYOUT","message":message,"roots":losers,"evidence":evidence}),
        );
        ignored.extend(losers);
    }
    let nodes=packages.into_iter().filter(|(root,_)|!ignored.contains(root))
        .map(|(root,(name,evidence))|json!({"id":format!("workspace:{root}"),"kind":"package","root":root,"identity":name,"evidence":evidence})).collect::<Vec<_>>();
    Ok(json!({"nodes":nodes,"candidates":candidates,"diagnostics":diagnostics}))
}

fn register(
    packages: &mut BTreeMap<String, (String, Vec<Value>)>,
    conflicts: &mut BTreeSet<String>,
    root: &str,
    identity: &str,
    evidence: Value,
) {
    let (name, records) = packages
        .entry(root.to_owned())
        .or_insert_with(|| (identity.to_owned(), Vec::new()));
    if name != identity {
        conflicts.insert(root.to_owned());
    }
    records.push(evidence);
}

pub(crate) fn parent<'a>(nodes: &'a [Value], path: &str) -> Option<&'a Value> {
    nodes
        .iter()
        .filter_map(|unit| {
            let root = unit["root"].as_str()?;
            (root != path
                && (root == "." || path.strip_prefix(root).is_some_and(|s| s.starts_with('/'))))
            .then_some((root, unit))
        })
        .max_by_key(|(root, _)| if *root == "." { 0 } else { root.len() })
        .map(|(_, unit)| unit)
}

pub(crate) fn project(repository: &str, layout: &Value, rows: &Value) -> Result<Value> {
    let nodes = layout["nodes"]
        .as_array()
        .ok_or("missing workspace nodes")?;
    let mut edges = Vec::new();
    for artifact in rows["graph"]["nodes"].as_array().ok_or("missing graph")? {
        if !matches!(
            artifact["kind"].as_str(),
            Some("document" | "migration" | "module" | "test")
        ) {
            continue;
        }
        let path = text(artifact, "filePath")?;
        if let Some(unit) = parent(nodes, path) {
            let from = text(artifact, "id")?;
            let to = text(unit, "id")?;
            edges.push(json!({"id":format!("contained_in_workspace:{from}->{to}"),"kind":"contained_in_workspace","from":from,"to":to,"evidence":unit["evidence"]}));
        }
    }
    for unit in nodes {
        let id = text(unit, "id")?;
        let to = parent(nodes, text(unit, "root")?)
            .map(|owner| text(owner, "id"))
            .transpose()?
            .unwrap_or(repository);
        edges.push(json!({"id":format!("workspace_member_of:{id}->{to}"),"kind":"workspace_member_of","from":id,"to":to,"evidence":unit["evidence"]}));
    }
    edges.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    let diagnostics = projected_diagnostics(layout)?;
    Ok(
        json!({"schemaVersion":1,"repositoryId":repository,"nodes":nodes,"edges":edges,
        "candidates":layout["candidates"],"diagnostics":diagnostics}),
    )
}

// Keep the rejected declaration as evidence. A literal glob such as
// packages/** is not an ancestor of any real file. Until its membership
// is understood, preflight must also see the declaring manifest's root.
fn projected_diagnostics(layout: &Value) -> Result<Vec<Value>> {
    let mut diagnostics = layout["diagnostics"]
        .as_array()
        .ok_or("missing workspace diagnostics")?
        .clone();
    let mut owners = BTreeMap::new();
    for issue in &diagnostics {
        let Some([item]) = issue["evidence"].as_array().map(Vec::as_slice) else {
            continue;
        };
        let field = text(item, "field")?;
        if field.starts_with("workspaces[")
            || field.starts_with("workspaces.packages[")
            || field.starts_with("packages[")
            || field.starts_with("workspace.members[")
            || field.starts_with("tool.uv.workspace.members[")
        {
            let path = text(item, "manifestPath")?;
            let root = path.rsplit_once('/').map_or(".", |(dir, _)| dir);
            owners.entry(root.to_owned()).or_insert_with(|| json!({
                "code": "AMBIGUOUS_LAYOUT", "roots": [root],
                "message": format!("Check {path}: use direct workspace paths or one-level member globs."),
                "evidence": [item],
            }));
        }
    }
    diagnostics.extend(owners.into_values());
    Ok(diagnostics)
}

#[cfg(all(test, feature = "partial-index"))]
mod tests {
    use super::*;
    use crate::acquire::{normal_root, retain_mixed};
    use std::fs;

    const CLAIM: &str = "[project]\nname = 'shared'\n";

    fn workspace(manifests: &[(&str, &str)], excluded: Option<&str>) -> Result<Value> {
        let tmp = tempfile::tempdir().unwrap();
        let root = normal_root(tmp.path().canonicalize().unwrap()).unwrap();
        let mut config = json!({"repositoryRoot":root, "version":2, "selectionMode":"globs-v1",
            "languages":{"python":"on"}});
        if manifests
            .iter()
            .any(|(path, _)| path.ends_with("Cargo.toml"))
        {
            config["languages"]["rust"] = json!("on");
        }
        fs::write(root.join("main.py"), "pass\n").unwrap();
        let mut candidates = vec![json!({"relPath":"main.py","language":"python",
            "selectionDecision":"selected","reason":"SELECTED"})];
        for &(path, contents) in manifests {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, contents).unwrap();
            let reason = if Some(path) == excluded {
                "EXCLUDE_MATCH"
            } else {
                "INCLUDE_MISS"
            };
            candidates.push(
                json!({"relPath":path,"language":"unknown","selectionDecision":"excluded",
                "analysisOutcome":"not_applicable","reason":reason}),
            );
        }
        let discovery = json!({"candidates":candidates,"files":[{"relPath":"main.py",
            "language":"python","role":"source","content":"pass\n"}],"dependencies":[]});
        let captured = retain_mixed(&root, &config, &discovery, true, excluded.is_some())?;
        layout(&captured)
    }

    #[test]
    fn invalid_toml_withdraws_all_identities_at_that_root_only() -> Result<()> {
        for (path, body) in [
            ("sub/Cargo.toml", "[package]\nversion='1.0.0'"),
            ("sub/Cargo.toml", "[package"),
            ("sub/pyproject.toml", "[[broken"),
            ("sub/pyproject.toml", "[project]\nname=42"),
        ] {
            let result = workspace(
                &[
                    ("sub/package.json", r#"{"name":"app"}"#),
                    (path, body),
                    ("other/package.json", r#"{"name":"ok"}"#),
                ],
                None,
            )?;
            assert_eq!(result["diagnostics"][0]["code"], "AMBIGUOUS_LAYOUT");
            assert_eq!(result["diagnostics"][0]["roots"], json!(["sub"]));
            assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
            assert_eq!(result["nodes"][0]["identity"], "ok");
        }
        Ok(())
    }

    #[test]
    fn invalid_python_name_cannot_declare_members() -> Result<()> {
        for entry in [
            "[project]\nname=''",
            "[project]\nname='   '",
            "[project]\nname=123",
            "project=42",
        ] {
            let body = format!("{entry}\n[tool.uv.workspace]\nmembers=['packages/*']");
            let result = workspace(
                &[
                    ("pyproject.toml", &body),
                    ("packages/a/pyproject.toml", "[project]\nname='shared'"),
                    ("copy/pyproject.toml", "[project]\nname='shared'"),
                ],
                None,
            )?;
            assert_eq!(result["nodes"], json!([]));
            assert_eq!(result["diagnostics"][0]["roots"], json!(["."]));
            assert_eq!(result["diagnostics"][0]["code"], "AMBIGUOUS_LAYOUT");
            assert_eq!(
                result["diagnostics"][1]["roots"],
                json!(["copy", "packages/a"])
            );
        }
        Ok(())
    }

    #[test]
    fn absent_python_name_keeps_virtual_membership() -> Result<()> {
        for entry in ["", "[project]\nversion='1.0'"] {
            let body = format!("{entry}\n[tool.uv.workspace]\nmembers=['packages/*']");
            let result = workspace(
                &[
                    ("pyproject.toml", &body),
                    ("packages/a/pyproject.toml", "[project]\nname='shared'"),
                    ("copy/pyproject.toml", "[project]\nname='shared'"),
                ],
                None,
            )?;
            assert_eq!(result["nodes"][0]["root"], "packages/a");
            assert_eq!(result["diagnostics"].as_array().unwrap().len(), 1);
            assert_eq!(result["diagnostics"][0]["roots"], json!(["copy"]));
        }
        Ok(())
    }

    #[test]
    fn package_patterns_do_not_bind_a_partially_refused_list() -> Result<()> {
        for (members, field) in [
            (json!(["./packages/*", "../escape"]), "workspaces"),
            (
                json!({"packages":["./packages/*", "../escape"]}),
                "workspaces.packages",
            ),
        ] {
            let manifest = json!({"workspaces":members}).to_string();
            let result = workspace(
                &[
                    ("web/package.json", &manifest),
                    ("web/packages/app/package.json", r#"{"name":"app"}"#),
                ],
                None,
            )?;
            assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
            let unit = &result["nodes"][0];
            assert_eq!(unit["root"], "web/packages/app");
            assert!(!unit["evidence"].as_array().unwrap().contains(&json!({
                "manifestPath":"web/package.json","field":format!("{field}[0]"),"value":"./packages/*"})));
            assert_eq!(result["diagnostics"].as_array().unwrap().len(), 1);
            let diagnostic = &result["diagnostics"][0];
            assert_eq!(diagnostic["code"], "AMBIGUOUS_LAYOUT");
            assert_eq!(diagnostic["roots"], json!(["../escape"]));
            assert_eq!(
                diagnostic["evidence"],
                json!([{
                "manifestPath":"web/package.json","field":format!("{field}[1]"),"value":"../escape"}])
            );
        }
        Ok(())
    }

    #[test]
    fn incomplete_patterns_do_not_prioritize_a_duplicate() -> Result<()> {
        for unsupported in [
            "packages/**",
            "{apps,packages}/*",
            "packages/{a,b}",
            "packages/@(a|b)",
            "packages/*(a)",
        ] {
            for entries in [
                json!(["packages/*", unsupported]),
                json!([unsupported, "packages/*"]),
            ] {
                let manifest = json!({"name":"app","workspaces":{"packages":entries}}).to_string();
                let result = workspace(
                    &[
                        ("package.json", &manifest),
                        ("packages/a/package.json", r#"{"name":"shared"}"#),
                        ("packages/nested/b/package.json", r#"{"name":"shared"}"#),
                    ],
                    None,
                )?;
                assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
                assert_eq!(result["nodes"][0]["identity"], "app");
                assert_eq!(
                    result["diagnostics"][0]["evidence"][0]["value"],
                    unsupported
                );
                assert_eq!(
                    result["diagnostics"][1]["roots"],
                    json!(["packages/a", "packages/nested/b"])
                );
            }
        }
        Ok(())
    }

    #[test]
    fn cargo_partial_list_does_not_prioritize_a_duplicate() -> Result<()> {
        let result = workspace(
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nmembers=['packages/*','packages/**']",
                ),
                ("packages/a/Cargo.toml", "[package]\nname='shared'"),
                ("packages/nested/b/Cargo.toml", "[package]\nname='shared'"),
            ],
            None,
        )?;
        assert_eq!(result["nodes"], json!([]));
        assert_eq!(
            result["diagnostics"][1]["roots"],
            json!(["packages/a", "packages/nested/b"])
        );
        Ok(())
    }

    #[test]
    fn package_negations_withdraw_the_whole_list_in_either_order() -> Result<()> {
        for (patterns, negative) in [
            (["packages/*", "!packages/fixtures"], 1),
            (["!packages/fixtures", "packages/*"], 0),
        ] {
            for (members, field) in [
                (json!(patterns), "workspaces"),
                (json!({"packages":patterns}), "workspaces.packages"),
            ] {
                let manifest = json!({"name":"app","workspaces":members}).to_string();
                let result = workspace(
                    &[
                        ("package.json", &manifest),
                        ("packages/fixtures/package.json", r#"{"name":"shared"}"#),
                        ("other/package.json", r#"{"name":"shared"}"#),
                        ("packages/keep/package.json", r#"{"name":"keep"}"#),
                    ],
                    None,
                )?;
                let nodes = result["nodes"].as_array().unwrap();
                assert_eq!(nodes.len(), 2);
                assert_eq!(nodes[0]["identity"], "app");
                assert_eq!(nodes[1]["identity"], "keep");
                assert_eq!(
                    nodes[1]["evidence"],
                    json!([{"manifestPath":"packages/keep/package.json",
                    "field":"name","value":"keep"}])
                );
                let diagnostics = result["diagnostics"].as_array().unwrap();
                assert_eq!(diagnostics.len(), 2);
                assert!(diagnostics.iter().all(|d| d["code"] == "AMBIGUOUS_LAYOUT"));
                assert_eq!(
                    diagnostics[0]["evidence"],
                    json!([{"manifestPath":"package.json",
                    "field":format!("{field}[{negative}]"),"value":"!packages/fixtures"}])
                );
                assert_eq!(
                    diagnostics[1]["roots"],
                    json!(["other", "packages/fixtures"])
                );
                assert!(
                    diagnostics[1]["evidence"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|e| e["field"] == "name")
                );
            }
        }
        Ok(())
    }

    #[test]
    fn package_declaration_accepts_only_one_relative_prefix() -> Result<()> {
        let path = "package.json";
        let expected = member_pattern(".", path, "workspaces", 0, "./packages/*")?;
        assert_eq!(expected.0, "packages");
        assert!(expected.1);
        assert_eq!(expected.2["value"], "./packages/*");
        for invalid in ["././packages/*", "./../escape", ".//absolute"] {
            assert!(member_pattern(".", path, "workspaces", 0, invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn empty_or_null_package_names_are_malformed_and_grant_no_priority() -> Result<()> {
        for name in [json!(""), json!(null)] {
            let manifest = json!({"name":name,"workspaces":["packages/*"]}).to_string();
            let result = workspace(
                &[
                    ("package.json", &manifest),
                    ("packages/app/package.json", r#"{"name":"shared"}"#),
                    ("copy/package.json", r#"{"name":"shared"}"#),
                ],
                None,
            )?;
            assert_eq!(result["nodes"], json!([]));
            assert_eq!(result["diagnostics"][0]["code"], "AMBIGUOUS_LAYOUT");
            assert_eq!(result["diagnostics"][0]["evidence"][0]["field"], "name");
            assert_eq!(
                result["diagnostics"][1]["roots"],
                json!(["copy", "packages/app"])
            );
        }
        Ok(())
    }

    #[test]
    fn invalid_package_list_rejects_the_whole_claim_before_registering() -> Result<()> {
        for members in [
            json!(null),
            json!("libs/*"),
            json!({}),
            json!({"packages":false}),
            json!(["libs/*", 7]),
        ] {
            let manifest = json!({"name":"bad","workspaces":members}).to_string();
            let result = workspace(
                &[
                    ("package.json", &manifest),
                    ("libs/a/package.json", r#"{"name":"shared"}"#),
                    ("copy/package.json", r#"{"name":"shared"}"#),
                ],
                None,
            )?;
            assert_eq!(result["nodes"], json!([]));
            assert_eq!(result["diagnostics"][0]["code"], "AMBIGUOUS_LAYOUT");
            assert_eq!(result["diagnostics"][0]["roots"], json!(["."]));
            assert_eq!(result["diagnostics"][1]["roots"], json!(["copy", "libs/a"]));
        }
        Ok(())
    }

    #[test]
    fn unsupported_package_globs_cannot_declare_a_workspace() -> Result<()> {
        let manifest = r#"{"name":"app","workspaces":["packages/**","!packages/fixtures","./../escape","/absolute"]}"#;
        let result = workspace(
            &[
                ("package.json", manifest),
                ("packages/pkg/package.json", r#"{"name":"pkg"}"#),
            ],
            None,
        )?;
        let nodes = result["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0]["identity"], "app");
        assert_eq!(nodes[1]["identity"], "pkg");
        assert_eq!(nodes[1]["evidence"].as_array().unwrap().len(), 1);
        let diagnostics = result["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 4);
        assert!(diagnostics.iter().all(|d| d["code"] == "AMBIGUOUS_LAYOUT"));
        Ok(())
    }

    #[test]
    fn a_rejected_glob_blocks_its_declaring_subtree_and_keeps_the_pattern() -> Result<()> {
        let layout = workspace(
            &[
                (
                    "web/package.json",
                    r#"{"workspaces":{"packages":["libs/**"]}}"#,
                ),
                ("web/libs/a/package.json", r#"{"name":"a"}"#),
                ("other/package.json", r#"{"name":"other"}"#),
            ],
            None,
        )?;
        let bound = project("repo:test", &layout, &json!({"graph":{"nodes":[]}}))?;
        let issues = bound["diagnostics"].as_array().unwrap();
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0]["roots"], json!(["libs/**"]));
        assert_eq!(issues[1]["roots"], json!(["web"]));
        assert_eq!(issues[1]["evidence"][0]["manifestPath"], "web/package.json");
        Ok(())
    }

    #[test]
    fn declarations_are_resolved_by_root_across_manifest_families() -> Result<()> {
        let js = r#"{"workspaces":["libs/*"]}"#;
        let uv = "[tool.uv.workspace]\nmembers=['libs/*']";
        let cargo = "[package]\nname='shared'\nversion='1.0.0'\nedition='2021'";
        for (root, declaration, member, other, identity) in [
            (
                "package.json",
                js,
                "libs/a/Cargo.toml",
                "copy/Cargo.toml",
                cargo,
            ),
            (
                "package.json",
                js,
                "libs/a/pyproject.toml",
                "copy/pyproject.toml",
                CLAIM,
            ),
            (
                "pyproject.toml",
                uv,
                "libs/a/package.json",
                "copy/package.json",
                r#"{"name":"shared"}"#,
            ),
        ] {
            let result = workspace(
                &[(root, declaration), (member, identity), (other, identity)],
                None,
            )?;
            assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
            assert_eq!(result["nodes"][0]["id"], "workspace:libs/a");
            assert_eq!(result["diagnostics"][0]["roots"], json!(["copy"]));
        }
        Ok(())
    }

    #[test]
    fn cargo_workspace_evidence_is_separate_from_rust_source_authority() -> Result<()> {
        let result = workspace(
            &[
                ("Cargo.toml", "[workspace]\nmembers=['crates/*']"),
                (
                    "crates/a/Cargo.toml",
                    "[package]\nname='app'\nversion='broken'\nedition='2021'",
                ),
                ("copy/Cargo.toml", "[package]\nname='app'"),
            ],
            None,
        )?;
        let unit = &result["nodes"][0];
        assert_eq!(unit["id"], "workspace:crates/a");
        assert!(unit["evidence"].as_array().unwrap().contains(
            &json!({"manifestPath":"Cargo.toml","field":"workspace.members[0]","value":"crates/*"})
        ));
        assert_eq!(result["diagnostics"][0]["roots"], json!(["copy"]));
        let rows = json!({"graph":{"nodes":[{"id":"doc:readme","kind":"document","filePath":"crates/a/README.md"}]}});
        let projection = project("repo:test", &result, &rows)?;
        assert_eq!(projection["edges"][0]["kind"], "contained_in_workspace");
        assert_eq!(projection["edges"][0]["to"], "workspace:crates/a");
        Ok(())
    }

    #[test]
    fn malformed_cargo_workspace_evidence_never_selects_a_root() -> Result<()> {
        let result = workspace(
            &[
                ("Cargo.toml", "[workspace]\nmembers=['../escape']"),
                ("broken/Cargo.toml", "[package]\nversion='1.0.0'"),
                (
                    "invalid/Cargo.toml",
                    "[package]\nname='bad'\n[workspace]\nmembers=[3]",
                ),
            ],
            None,
        )?;
        assert_eq!(result["nodes"], json!([]));
        assert_eq!(result["diagnostics"].as_array().unwrap().len(), 3);
        assert!(
            result["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .all(|d| d["code"] == "AMBIGUOUS_LAYOUT")
        );
        Ok(())
    }

    #[test]
    fn excluded_manifest_member_cannot_win_a_name_collision() -> Result<()> {
        for (leaf, header, name) in [
            ("Cargo.toml", "workspace", "[package]\nname='shared'"),
            ("pyproject.toml", "tool.uv.workspace", CLAIM),
        ] {
            let manifest = format!(
                "[{header}]\nmembers=['crates/*','crates/fixtures']\nexclude=['crates/fixtures']"
            );
            let fixture = format!("crates/fixtures/{leaf}");
            let other = format!("other/{leaf}");
            let result = workspace(&[(leaf, &manifest), (&fixture, name), (&other, name)], None)?;
            assert_eq!(result["nodes"], json!([]));
            let diagnostics = result["diagnostics"].as_array().unwrap();
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0]["code"], "AMBIGUOUS_LAYOUT");
            assert_eq!(diagnostics[0]["roots"], json!(["crates/fixtures", "other"]));
            let evidence = diagnostics[0]["evidence"].as_array().unwrap();
            assert_eq!(evidence.len(), 2);
            assert!(
                evidence
                    .iter()
                    .all(|e| e["field"].as_str().unwrap().ends_with(".name"))
            );
        }
        Ok(())
    }

    #[test]
    fn direct_and_child_exclusions_are_relative_and_preserve_package_names() -> Result<()> {
        for (manifest, header) in [
            ("web/Cargo.toml", "workspace"),
            ("web/pyproject.toml", "tool.uv.workspace"),
        ] {
            let body = format!(
                "[{header}]\nmembers=['libs/*','skip/*','skip/nested/*']\nexclude=['./libs/disabled','skip/*']"
            );
            let result = workspace(
                &[
                    (manifest, &body),
                    ("web/libs/disabled/package.json", r#"{"name":"disabled"}"#),
                    ("web/libs/active/package.json", r#"{"name":"primary"}"#),
                    ("copy/package.json", r#"{"name":"primary"}"#),
                    ("web/skip/demo/package.json", r#"{"name":"demo"}"#),
                    ("web/skip/nested/site/package.json", r#"{"name":"site"}"#),
                ],
                None,
            )?;
            let nodes = result["nodes"].as_array().unwrap();
            assert_eq!(nodes.len(), 4);
            let unit = |name: &str| nodes.iter().find(|n| n["identity"] == name).unwrap();
            assert_eq!(unit("disabled")["evidence"].as_array().unwrap().len(), 1);
            assert_eq!(unit("demo")["evidence"].as_array().unwrap().len(), 1);
            assert_eq!(unit("primary")["root"], "web/libs/active");
            for (name, i) in [("primary", 0), ("site", 2)] {
                assert!(
                    unit(name)["evidence"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|e| e["manifestPath"] == manifest
                            && e["field"] == format!("{header}.members[{i}]"))
                );
            }
            assert_eq!(result["diagnostics"][0]["roots"], json!(["copy"]));
        }
        Ok(())
    }

    #[test]
    fn unsupported_exclusion_withdraws_only_the_affected_manifest_priority() -> Result<()> {
        for (leaf, header, project) in [
            ("Cargo.toml", "workspace", "package"),
            ("pyproject.toml", "tool.uv.workspace", "project"),
        ] {
            for exclude in [
                "'lib/*'",
                "[7]",
                "['lib/a','lib/**']",
                "['../lib']",
                "['lib/{a,b}']",
            ] {
                let body = format!(
                    "[{project}]\nname='root'\n[{header}]\nmembers=['lib/*']\nexclude={exclude}"
                );
                let result = workspace(
                    &[
                        (leaf, &body),
                        ("lib/a/package.json", r#"{"name":"shared"}"#),
                        ("copy/package.json", r#"{"name":"shared"}"#),
                        ("lib/ok/package.json", r#"{"name":"ok"}"#),
                    ],
                    None,
                )?;
                let nodes = result["nodes"].as_array().unwrap();
                assert_eq!(nodes.len(), 2);
                assert_eq!(nodes[0]["identity"], "root");
                assert_eq!(nodes[1]["identity"], "ok");
                assert_eq!(nodes[1]["evidence"].as_array().unwrap().len(), 1);
                let warnings = result["diagnostics"].as_array().unwrap();
                assert_eq!(warnings.len(), 2);
                assert_eq!(warnings[0]["code"], "AMBIGUOUS_LAYOUT");
                assert_eq!(warnings[0]["evidence"][0]["manifestPath"], leaf);
                assert!(
                    warnings[0]["evidence"][0]["field"]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("{header}.exclude"))
                );
                assert_eq!(warnings[1]["roots"], json!(["copy", "lib/a"]));
            }
        }
        Ok(())
    }

    #[test]
    fn one_manifest_cannot_cancel_another_manifest_declaration() -> Result<()> {
        let result = workspace(
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nmembers=['lib/*']\nexclude=['lib/a']",
                ),
                (
                    "pyproject.toml",
                    "[tool.uv.workspace]\nmembers=['lib/a']\nexclude=[]",
                ),
                ("lib/a/pyproject.toml", CLAIM),
                ("copy/pyproject.toml", CLAIM),
            ],
            None,
        )?;
        assert_eq!(result["nodes"][0]["root"], "lib/a");
        assert_eq!(
            result["nodes"][0]["evidence"],
            json!([
                {"manifestPath":"lib/a/pyproject.toml","field":"project.name","value":"shared"},
                {"manifestPath":"pyproject.toml","field":"tool.uv.workspace.members[0]","value":"lib/a"}
            ])
        );
        Ok(())
    }

    #[test]
    fn one_declared_uv_member_keeps_its_identity_and_evidence() {
        let result = workspace(
            &[
                (
                    "tools/pyproject.toml",
                    "[tool.uv.workspace]\nmembers = ['libs/*', 'libs/core']\n",
                ),
                ("tools/libs/core/pyproject.toml", CLAIM),
                ("libs/core/pyproject.toml", CLAIM),
            ],
            None,
        )
        .unwrap();
        assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
        let unit = &result["nodes"][0];
        assert_eq!(unit["id"], "workspace:tools/libs/core");
        assert_eq!(unit["identity"], "shared");
        assert_eq!(
            unit["evidence"],
            json!([
                {"manifestPath":"tools/libs/core/pyproject.toml","field":"project.name","value":"shared"},
                {"manifestPath":"tools/pyproject.toml","field":"tool.uv.workspace.members[0]","value":"libs/*"},
                {"manifestPath":"tools/pyproject.toml","field":"tool.uv.workspace.members[1]","value":"libs/core"}
            ])
        );
        assert_eq!(result["diagnostics"][0]["code"], "AMBIGUOUS_LAYOUT");
        assert_eq!(result["diagnostics"][0]["roots"], json!(["libs/core"]));
    }

    #[test]
    fn zero_or_multiple_declared_uv_claimants_are_ambiguous() {
        for pattern in ["other/*", "libs/*"] {
            let manifest = format!("[tool.uv.workspace]\nmembers = ['{pattern}']\n");
            let result = workspace(
                &[
                    ("pyproject.toml", &manifest),
                    ("libs/a/pyproject.toml", CLAIM),
                    ("libs/b/pyproject.toml", CLAIM),
                ],
                None,
            )
            .unwrap();
            assert_eq!(result["nodes"], json!([]));
            assert_eq!(result["diagnostics"][0]["code"], "AMBIGUOUS_LAYOUT");
            assert_eq!(
                result["diagnostics"][0]["roots"],
                json!(["libs/a", "libs/b"])
            );
        }
    }

    #[test]
    fn uv_patterns_cannot_restore_an_excluded_manifest() {
        let duplicate = "libs/b/pyproject.toml";
        let result = workspace(
            &[
                (
                    "pyproject.toml",
                    "[tool.uv.workspace]\nmembers = ['libs/*']\n",
                ),
                ("libs/a/pyproject.toml", CLAIM),
                (duplicate, CLAIM),
            ],
            Some(duplicate),
        )
        .unwrap();
        assert_eq!(result["diagnostics"], json!([]));
        assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(result["nodes"][0]["root"], "libs/a");
    }

    #[test]
    fn malformed_or_escaping_uv_patterns_emit_ambiguous_layout_and_never_prioritize_duplicates()
    -> Result<()> {
        for members in [
            "'libs/*'",
            "[7]",
            "['/abs']",
            "['C:/abs']",
            "['../escape']",
            "['nested/../escape']",
            "['.']",
            "['libs/**']",
            "['libs/*', 'libs/**']",
        ] {
            let manifest = format!("[tool.uv.workspace]\nmembers = {members}\n");
            let result = workspace(
                &[
                    ("pyproject.toml", &manifest),
                    ("libs/a/pyproject.toml", CLAIM),
                    ("copy/pyproject.toml", CLAIM),
                ],
                None,
            )?;
            assert_eq!(result["nodes"], json!([]), "{members}");
            let diagnostics = result["diagnostics"].as_array().unwrap();
            assert!(
                diagnostics.len() >= 2
                    && diagnostics.iter().all(|d| d["code"] == "AMBIGUOUS_LAYOUT"),
                "{members}: {diagnostics:?}"
            );
            assert_eq!(
                diagnostics[0]["evidence"][0]["manifestPath"], "pyproject.toml",
                "{members}"
            );
            assert_eq!(
                diagnostics.last().unwrap()["roots"],
                json!(["copy", "libs/a"]),
                "{members}"
            );
        }
        Ok(())
    }

    #[test]
    fn unreadable_manifests_always_report_manifest_path_evidence() -> Result<()> {
        let result = workspace(
            &[
                ("broken-json/package.json", "{invalid"),
                ("broken-toml/Cargo.toml", "[package"),
                ("missing-name/Cargo.toml", "[package]\nversion='1.0.0'"),
                ("broken-py/pyproject.toml", "[[broken"),
                ("broken-pnpm/pnpm-workspace.yaml", "packages: 42\n"),
            ],
            None,
        )?;
        assert_eq!(result["nodes"], json!([]));
        let diagnostics = result["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 5);
        let paths: BTreeSet<_> = diagnostics
            .iter()
            .map(|d| {
                let ev = &d["evidence"][0];
                assert!(ev["field"].as_str().is_some_and(|s| !s.is_empty()));
                assert!(ev["value"].as_str().is_some_and(|s| !s.is_empty()));
                ev["manifestPath"].as_str().unwrap()
            })
            .collect();
        assert_eq!(
            paths,
            BTreeSet::from([
                "broken-json/package.json",
                "broken-pnpm/pnpm-workspace.yaml",
                "broken-py/pyproject.toml",
                "broken-toml/Cargo.toml",
                "missing-name/Cargo.toml",
            ])
        );
        Ok(())
    }

    #[test]
    fn workspace_root_keeps_identity_against_non_member_fixture_while_member_collision_fails_closed()
    -> Result<()> {
        let root_manifest = r#"{"name":"app","workspaces":["packages/*"]}"#;
        let fixture_clash = workspace(
            &[
                ("package.json", root_manifest),
                ("packages/core/package.json", r#"{"name":"core"}"#),
                ("fixtures/template/package.json", r#"{"name":"app"}"#),
                ("fixtures/core/package.json", r#"{"name":"core"}"#),
            ],
            None,
        )?;
        let nodes = fixture_clash["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0]["root"], ".");
        assert_eq!(nodes[0]["identity"], "app");
        assert_eq!(nodes[1]["root"], "packages/core");
        assert_eq!(nodes[1]["identity"], "core");
        let diag_roots: BTreeSet<_> = fixture_clash["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|d| d["roots"].as_array().unwrap())
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            diag_roots,
            BTreeSet::from(["fixtures/core", "fixtures/template"])
        );

        let root_vs_member = workspace(
            &[
                ("package.json", root_manifest),
                ("packages/app/package.json", r#"{"name":"app"}"#),
            ],
            None,
        )?;
        assert_eq!(root_vs_member["nodes"], json!([]));
        assert_eq!(
            root_vs_member["diagnostics"][0]["roots"],
            json!([".", "packages/app"])
        );

        let two_members = workspace(
            &[
                ("package.json", root_manifest),
                ("packages/a/package.json", r#"{"name":"shared"}"#),
                ("packages/b/package.json", r#"{"name":"shared"}"#),
            ],
            None,
        )?;
        assert_eq!(two_members["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(two_members["nodes"][0]["root"], ".");
        assert_eq!(
            two_members["diagnostics"][0]["roots"],
            json!(["packages/a", "packages/b"])
        );
        Ok(())
    }

    #[test]
    fn pnpm_workspace_yaml_resolves_declared_members_and_refuses_unmodeled_syntax() -> Result<()> {
        let yaml = "\u{feff}# workspace config\npackages:\n  - \"./packages/*\" # member glob\n  - 'tools/cli'\nonlyBuiltDependencies:\n  - esbuild\n";
        let result = workspace(
            &[
                ("pnpm-workspace.yaml", yaml),
                ("package.json", r#"{"name":"monorepo"}"#),
                ("packages/core/package.json", r#"{"name":"@org/core"}"#),
                ("tools/cli/package.json", r#"{"name":"@org/cli"}"#),
                ("fixtures/core/package.json", r#"{"name":"@org/core"}"#),
                ("fixtures/root/package.json", r#"{"name":"monorepo"}"#),
            ],
            None,
        )?;
        let nodes = result["nodes"].as_array().unwrap();
        let kept: BTreeMap<_, _> = nodes
            .iter()
            .map(|n| (n["root"].as_str().unwrap(), n["identity"].as_str().unwrap()))
            .collect();
        assert_eq!(
            kept,
            BTreeMap::from([
                (".", "monorepo"),
                ("packages/core", "@org/core"),
                ("tools/cli", "@org/cli"),
            ])
        );
        let core = nodes.iter().find(|n| n["root"] == "packages/core").unwrap();
        assert!(core["evidence"].as_array().unwrap().contains(&json!({
            "manifestPath": "pnpm-workspace.yaml",
            "field": "packages[0]",
            "value": "./packages/*"
        })));
        let diag_roots: BTreeSet<_> = result["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|d| d["roots"].as_array().unwrap())
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            diag_roots,
            BTreeSet::from(["fixtures/core", "fixtures/root"])
        );

        let flow = workspace(
            &[
                ("pnpm-workspace.yaml", "packages: [\"packages/*\"]\n"),
                ("packages/a/package.json", r#"{"name":"shared"}"#),
                ("packages/b/package.json", r#"{"name":"shared"}"#),
            ],
            None,
        )?;
        assert_eq!(flow["nodes"], json!([]));
        assert_eq!(
            flow["diagnostics"][0]["roots"],
            json!(["packages/a", "packages/b"])
        );

        let negated = workspace(
            &[
                (
                    "pnpm-workspace.yaml",
                    "packages:\n  - \"packages/*\"\n  - \"!packages/fixtures\"\n",
                ),
                ("packages/fixtures/package.json", r#"{"name":"shared"}"#),
                ("other/package.json", r#"{"name":"shared"}"#),
            ],
            None,
        )?;
        assert_eq!(negated["nodes"], json!([]));
        assert_eq!(
            negated["diagnostics"][0]["evidence"],
            json!([{"manifestPath":"pnpm-workspace.yaml","field":"packages[1]","value":"!packages/fixtures"}])
        );
        assert_eq!(
            negated["diagnostics"][1]["roots"],
            json!(["other", "packages/fixtures"])
        );

        let bad_glob = workspace(
            &[
                ("pnpm-workspace.yaml", "packages:\n  - \"packages/**\"\n"),
                ("packages/a/package.json", r#"{"name":"a"}"#),
            ],
            None,
        )?;
        let projected = project("repo:test", &bad_glob, &json!({"graph":{"nodes":[]}}))?;
        let issues = projected["diagnostics"].as_array().unwrap();
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0]["roots"], json!(["packages/**"]));
        assert_eq!(issues[1]["roots"], json!(["."]));
        assert_eq!(
            issues[1]["evidence"][0]["manifestPath"],
            "pnpm-workspace.yaml"
        );

        for invalid in [
            "packages: \"packages/*\"\n",
            "packages:\n",
            "onlyBuiltDependencies:\n  - esbuild\n",
            "packages:\n  - 7\n",
            "packages:\n  - 0x10\n",
            "packages:\n  - 0o77\n",
            "packages:\n  - .inf\n",
            "packages:\n  - +.INF\n",
            "packages:\n  - -.inf\n",
            "packages:\n  - .NaN\n",
            "packages:\n  - - packages/*\n",
            "packages:\n  - -\n",
            "packages:\n  - ---\n",
            "packages:\n  - ...\n",
            "packages:\n  - a\"b\"c\n",
            "packages:\n  - a'b'c\n",
            "packages: [a\"b,c\"d]\n",
            "packages: [a'b'c]\n",
            "\"packages\":\n  - packages/*\n",
            "'packages':\n  - packages/*\n",
            "packages:\n  - packages/*\n\"packages\":\n  - other/*\n",
            "packages:\n  - packages/*\nother: &anchor\n  - a\n",
            "packages:\n  - packages/*\nother:\n  - *alias\n",
            "packages:\n  - packages/*\nother:\n  <<: base\n",
            "packages:\n  - packages/*\nother: !custom foo\n",
            "packages:\n  - packages/*\nother:\n  - a\tb\n",
            "other: [unclosed\npackages:\n  - packages/*\n",
            "packages:\n  - packages/*\nother: [a, b]]\n",
            "packages:\n  - *alias\n",
            "packages:\n  - foo: bar\n",
            "packages:\n  - \"unclosed\n",
            "packages:\n\t- packages/*\n",
            "packages:\n  - |\n    packages/*\n",
            "---\npackages:\n  - packages/*\n---\npackages:\n  - other/*\n",
        ] {
            let bad = workspace(
                &[
                    ("pnpm-workspace.yaml", invalid),
                    ("packages/a/package.json", r#"{"name":"shared"}"#),
                    ("copy/package.json", r#"{"name":"shared"}"#),
                ],
                None,
            )?;
            assert_eq!(bad["nodes"], json!([]), "{invalid}");
            assert_eq!(
                bad["diagnostics"][0]["code"], "AMBIGUOUS_LAYOUT",
                "{invalid}"
            );
            assert_eq!(
                bad["diagnostics"][0]["evidence"][0]["manifestPath"], "pnpm-workspace.yaml",
                "{invalid}"
            );
            assert_eq!(
                bad["diagnostics"][1]["roots"],
                json!(["copy", "packages/a"]),
                "{invalid}"
            );
        }
        Ok(())
    }
}
