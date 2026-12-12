use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use serde_json::{Map, Value, json};

use crate::{js_whitespace, parse_target_binding_value, scan_semantic_blocks};

const STATUSES: &[&str] = &[
    "declared",
    "proposed",
    "assumed",
    "tested",
    "statically_verified",
    "runtime_verified",
    "contradicted",
    "stale",
];
const LIFECYCLES: &[&str] = &[
    "draft",
    "active",
    "verified",
    "partial",
    "blocked",
    "stale",
    "superseded",
];
const PROVENANCES: &[&str] = &["author", "agent", "derived"];

pub fn parse_semantic_source(text: &str, file: &str) -> Value {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let terminated_lines = lines.len().saturating_sub(1);
    for line in &mut lines[..terminated_lines] {
        if line.ends_with('\r') {
            line.pop();
        }
    }
    let (refinements, mut diagnostics, consumed) = parse_refinements(&lines, file);
    let scanned = scan_semantic_blocks(&lines, file, &consumed);
    diagnostics.extend(array(&scanned, "diagnostics").cloned());
    let mut nodes = Vec::new();
    let mut changes = Vec::new();
    let mut node_blocks = Vec::new();
    let mut change_blocks = Vec::new();
    for block in array(&scanned, "blocks") {
        let entity = finalize(block, file, &mut diagnostics);
        if string(block, "kind") == "change" {
            changes.push(entity);
            change_blocks.push(block);
        } else {
            nodes.push(entity);
            node_blocks.push(block);
        }
    }
    nodes = validate_entities(nodes, &node_blocks, "nodes", file, &mut diagnostics);
    changes = validate_entities(changes, &change_blocks, "changes", file, &mut diagnostics);
    let compatibility: Vec<_> = nodes
        .iter()
        .chain(&changes)
        .filter_map(|entity| {
            let mut uncertainties = Vec::new();
            if entity.get("appliesAtLevel").is_none() {
                uncertainties.push("appliesAtLevel");
            }
            if [
                "relations",
                "serves",
                "preserves",
                "requiresEvidence",
                "openUnknowns",
            ]
            .iter()
            .any(|key| array(entity, key).next().is_some())
            {
                uncertainties.push("refinementEvidence");
            }
            (!uncertainties.is_empty()).then(|| {
                json!({
                    "schemaVersion":1, "source":"legacy_semantic_dsl_v1",
                    "subjectId":entity["id"], "uncertainties":uncertainties,
                })
            })
        })
        .collect();
    json!({"model":{"nodes":nodes,"changes":changes,"refinementRelations":refinements},
        "diagnostics":diagnostics,"compatibility":compatibility})
}

fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

fn array<'a>(item: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    item[key].as_array().into_iter().flatten()
}

fn diagnostic(
    file: &str,
    line: usize,
    column: usize,
    code: Option<&str>,
    severity: &str,
    message: impl AsRef<str>,
) -> Value {
    let mut value = json!({"file":file,"line":line,"column":column,"severity":severity,"message":message.as_ref()});
    if let Some(code) = code {
        value["code"] = json!(code);
    }
    value
}

fn field_diagnostic(
    file: &str,
    field: &Value,
    code: Option<&str>,
    severity: &str,
    message: impl AsRef<str>,
) -> Value {
    diagnostic(
        file,
        field["line"].as_u64().unwrap_or(1) as usize,
        field["column"].as_u64().unwrap_or(1) as usize,
        code,
        severity,
        message,
    )
}

fn relation_kind(key: &str) -> Option<&str> {
    match key {
        "requires" => Some("requires_evidence"),
        "serves" | "preserves" | "implements" | "depends_on" | "justifies"
        | "requires_evidence" | "proved_by" | "risks" | "contradicts" | "supersedes" => Some(key),
        _ => None,
    }
}

fn push_unique(items: &mut Vec<Value>, value: Value) {
    if !items.contains(&value) {
        items.push(value);
    }
}

fn repository_link(key: &str, value: &str) -> Value {
    let file_value;
    let value = if key == "file" {
        file_value = format!("file:{value}");
        file_value.as_str()
    } else {
        value
    }
    .trim_matches(js_whitespace);
    if let Some(path) = value.strip_prefix("file:") {
        return json!({"kind":"file","ref":path});
    }
    let kind = [
        ("sym:", "symbol"),
        ("inv:", "invariant"),
        ("contract:", "contract"),
        ("cap:", "capability"),
        ("test:", "test"),
        ("mig:", "migration"),
        ("claim:", "claim"),
        ("ev:", "evidence"),
    ]
    .into_iter()
    .find(|(prefix, _)| value.starts_with(prefix))
    .map_or("file", |(_, kind)| kind);
    json!({"kind":kind,"ref":value})
}

fn finalize(block: &Value, file: &str, diagnostics: &mut Vec<Value>) -> Value {
    let kind = string(block, "kind");
    let change = kind == "change";
    let mut statement = "";
    let mut provenance = "author";
    let mut status_field = None;
    let mut level = None;
    let mut level_seen = false;
    let mut links = Vec::new();
    let mut tags = Vec::new();
    let mut metadata = Map::new();
    for field in array(block, "fields") {
        let key = string(field, "key");
        let value = string(field, "value");
        match key {
            "statement" | "rule" => statement = value,
            "status" => status_field = Some(field),
            "provenance" => {
                if PROVENANCES.contains(&value) {
                    provenance = value;
                } else {
                    diagnostics.push(field_diagnostic(
                        file,
                        field,
                        None,
                        "warning",
                        format!("unknown provenance \"{value}\" (using \"author\")"),
                    ));
                }
            }
            "appliesAtLevel" => {
                if level_seen {
                    diagnostics.push(field_diagnostic(
                        file,
                        field,
                        Some("SEMANTIC_LEVEL_DUPLICATE"),
                        "error",
                        "duplicate appliesAtLevel field",
                    ));
                }
                level_seen = true;
                if value.len() == 1 && matches!(value.as_bytes()[0], b'1'..=b'6') {
                    level = value.parse::<u64>().ok();
                } else {
                    diagnostics.push(field_diagnostic(file,field,Some("SEMANTIC_LEVEL_INVALID"),"error",format!("invalid appliesAtLevel \"{value}\" (expected authored level 1..6; L0 is observed_hunk only)")));
                }
            }
            "link" | "file" => push_unique(&mut links, repository_link(key, value)),
            "tag" => push_unique(&mut tags, json!(value)),
            "meta" => {
                if let Some((key, value)) = value.split_once('=') {
                    let key = key.trim_matches(js_whitespace);
                    if key != "__proto__" {
                        metadata.insert(key.to_owned(), json!(value.trim_matches(js_whitespace)));
                    }
                } else {
                    diagnostics.push(field_diagnostic(
                        file,
                        field,
                        None,
                        "warning",
                        format!("meta expects \"key=value\", got \"{value}\""),
                    ));
                }
            }
            _ if relation_kind(key).is_none() && !matches!(key, "unknown" | "target") => {
                diagnostics.push(field_diagnostic(
                    file,
                    field,
                    None,
                    "warning",
                    format!("unknown field \"{key}\" (ignored)"),
                ));
            }
            _ => (),
        }
    }
    if statement.is_empty() {
        diagnostics.push(diagnostic(
            file,
            block["headerLine"].as_u64().unwrap_or(1) as usize,
            1,
            None,
            "warning",
            format!("{kind} \"{}\" has no statement", string(block, "id")),
        ));
    }
    let mut status = if change {
        "draft"
    } else {
        match kind {
            "assumption" => "assumed",
            "evidence" => "proposed",
            _ => "declared",
        }
    };
    if let Some(field) = status_field {
        let raw = string(field, "value");
        if (if change { LIFECYCLES } else { STATUSES }).contains(&raw) {
            status = raw;
        } else {
            let message = if change {
                format!(
                    "unknown change lifecycle \"{raw}\" (expected draft|active|verified|partial|blocked|stale|superseded)"
                )
            } else {
                format!("unknown status \"{raw}\" for {kind}")
            };
            diagnostics.push(field_diagnostic(file, field, None, "error", message));
        }
    }
    let mut entity = json!({"id":block["id"],"statement":statement,"provenance":provenance,
        "sourceRefs":[{"file":file,"line":block["headerLine"]}],"repositoryLinks":links,"tags":tags});
    if change {
        entity["lifecycle"] = json!(status);
        let mut references: [Vec<Value>; 4] = Default::default();
        let mut target_seen = false;
        for field in array(block, "fields") {
            let key = string(field, "key");
            let value = string(field, "value");
            if key == "target" {
                if target_seen {
                    diagnostics.push(field_diagnostic(
                        file,
                        field,
                        Some("CHANGE_TARGET_DUPLICATE"),
                        "error",
                        "duplicate target binding",
                    ));
                    continue;
                }
                target_seen = true;
                let binding = parse_target_binding_value(value);
                if let Some(code) = binding["code"].as_str() {
                    diagnostics.push(field_diagnostic(
                        file,
                        field,
                        Some(code),
                        "error",
                        string(&binding, "message"),
                    ));
                } else {
                    entity["targetBinding"] = binding;
                }
                continue;
            }
            let reference = match key {
                "unknown" => Some(3),
                _ => match relation_kind(key) {
                    Some("serves") => Some(0),
                    Some("preserves") => Some(1),
                    Some("requires_evidence") => Some(2),
                    Some(_) => {
                        diagnostics.push(field_diagnostic(file,field,None,"warning",format!("relation \"{key}\" is not tracked on a change contract (use serves/preserves/requires/unknown); ignored")));
                        None
                    }
                    None => None,
                },
            };
            if let Some(index) = reference {
                push_unique(&mut references[index], json!(value));
            }
        }
        for (key, values) in ["serves", "preserves", "requiresEvidence", "openUnknowns"]
            .into_iter()
            .zip(references)
        {
            entity[key] = json!(values);
        }
    } else {
        entity["kind"] = json!(kind);
        entity["status"] = json!(status);
        let mut relations = Vec::new();
        for field in array(block, "fields") {
            let key = string(field, "key");
            if key == "unknown" {
                diagnostics.push(field_diagnostic(
                    file,
                    field,
                    None,
                    "warning",
                    format!(
                        "\"unknown:\" is only meaningful on a change block (ignored on {kind})"
                    ),
                ));
            } else if let Some(kind) = relation_kind(key) {
                push_unique(&mut relations, json!({"kind":kind,"to":field["value"]}));
            }
        }
        entity["relations"] = json!(relations);
    }
    if let Some(level) = level {
        entity["appliesAtLevel"] = json!(level);
    }
    if !metadata.is_empty() {
        entity["metadata"] = Value::Object(metadata);
    }
    entity
}

fn validate_entities(
    entities: Vec<Value>,
    blocks: &[&Value],
    collection: &str,
    file: &str,
    diagnostics: &mut Vec<Value>,
) -> Vec<Value> {
    entities.into_iter().enumerate().filter_map(|(index,entity)| {
        let mut valid = true;
        for (item_index,link) in array(&entity,"repositoryLinks").enumerate() {
            if string(link,"ref").is_empty() {
                valid = false;
                let block = blocks[index];
                let field = array(block,"fields").find(|field| matches!(string(field,"key"),"link"|"file") && repository_link(string(field,"key"),string(field,"value")) == *link);
                let (line,column) = field.map_or((block["headerLine"].as_u64().unwrap_or(1),1),|field| (field["line"].as_u64().unwrap_or(1),field["column"].as_u64().unwrap_or(1)));
                diagnostics.push(diagnostic(file,line as usize,column as usize,Some("SEMANTIC_SCHEMA_INVALID"),"error",format!("{collection}.{index}.repositoryLinks.{item_index}.ref: String must contain at least 1 character(s)")));
            }
        }
        valid.then_some(entity)
    }).collect()
}

const REFINEMENT_KINDS: &[&str] = &[
    "decomposes_to",
    "realizes",
    "implements",
    "constrained_by",
    "proved_by",
];
const EPISTEMIC_STATUSES: &[&str] = &[
    "human_declared",
    "statically_observed",
    "dynamically_observed",
    "test_observed",
    "historically_observed",
    "llm_inferred",
    "hypothetical",
];
const EVIDENCE_KINDS: &[&str] = &[
    "semantic_node",
    "observed_diff_hunk",
    "document_span",
    "test_result",
    "commit",
];

struct Token {
    value: String,
    column: usize,
}

fn tokenize(line: &str) -> Result<Vec<Token>, usize> {
    let mut tokens = Vec::new();
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        while bytes.get(index) == Some(&b' ') {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let column = index + 1;
        if bytes[index] == b'"' {
            let mut end = index + 1;
            let mut escaped = false;
            while let Some(&character) = bytes.get(end) {
                if escaped {
                    escaped = false;
                } else if character == b'\\' {
                    escaped = true;
                } else if character == b'"' {
                    break;
                }
                end += 1;
            }
            if end >= bytes.len() {
                return Err(column);
            }
            let value: String = serde_json::from_str(&line[index..=end]).map_err(|_| column)?;
            if !printable_ascii(&value) {
                return Err(column);
            }
            tokens.push(Token { value, column });
            index = end + 1;
            if index < bytes.len() && bytes[index] != b' ' {
                return Err(index + 1);
            }
        } else {
            let mut end = index;
            while end < bytes.len() && bytes[end] != b' ' {
                end += 1;
            }
            let value = &line[index..end];
            if !value.is_ascii() || value.contains(['"', '\\']) {
                return Err(column);
            }
            tokens.push(Token {
                value: value.to_owned(),
                column,
            });
            index = end;
        }
    }
    Ok(tokens)
}

fn refinement_error(
    file: &str,
    line: usize,
    column: usize,
    code: &str,
    message: impl AsRef<str>,
) -> Value {
    diagnostic(file, line, column, Some(code), "error", message)
}

fn parse_endpoint(
    tokens: &[Token],
    offset: usize,
    file: &str,
    line: usize,
    diagnostics: &mut Vec<Value>,
) -> Option<Value> {
    let tag = tokens.get(offset);
    let value = tokens.get(offset + 1);
    let (Some(tag), Some(value)) = (tag, value) else {
        diagnostics.push(refinement_error(
            file,
            line,
            tag.map_or(1, |tag| tag.column),
            "RELATION_INVALID_ENDPOINT",
            "expected a tagged semantic or observed_hunk endpoint",
        ));
        return None;
    };
    if tokens.len() != offset + 2 {
        diagnostics.push(refinement_error(
            file,
            line,
            tag.column,
            "RELATION_INVALID_ENDPOINT",
            "expected a tagged semantic or observed_hunk endpoint",
        ));
        return None;
    }
    match tag.value.as_str() {
        "semantic" if value.value.is_empty() => {
            diagnostics.push(refinement_error(
                file,
                line,
                value.column,
                "RELATION_INVALID_ENDPOINT",
                "semantic endpoint id must not be empty",
            ));
            None
        }
        "semantic" => Some(json!({"plane":"B","kind":"semantic_node","nodeId":value.value})),
        "observed_hunk" if !sha256(&value.value) => {
            diagnostics.push(refinement_error(
                file,
                line,
                value.column,
                "RELATION_MALFORMED_DIGEST",
                "observed_hunk endpoint requires sha256:<64-lowercase-hex>",
            ));
            None
        }
        "observed_hunk" => {
            Some(json!({"plane":"A","kind":"observed_diff_hunk","coordinateDigest":value.value}))
        }
        _ => {
            diagnostics.push(refinement_error(
                file,
                line,
                tag.column,
                "RELATION_INVALID_ENDPOINT",
                format!("unknown endpoint tag \"{}\"", tag.value),
            ));
            None
        }
    }
}

fn sha256(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte,b'0'..=b'9'|b'a'..=b'f'))
    })
}

fn printable_ascii(value: &str) -> bool {
    value.bytes().all(|byte| (b' '..=b'~').contains(&byte))
}

fn ascii_token(value: &str) -> Option<String> {
    if !printable_ascii(value) {
        return None;
    }
    if !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'.' | b'_' | b':' | b'/' | b'@' | b'+' | b'-')
        })
    {
        Some(value.to_owned())
    } else {
        serde_json::to_string(value).ok()
    }
}

fn endpoint_text(endpoint: &Value) -> Option<String> {
    if endpoint["plane"] == "B" {
        Some(format!(
            "semantic {}",
            ascii_token(string(endpoint, "nodeId"))?
        ))
    } else {
        Some(format!(
            "observed_hunk {}",
            string(endpoint, "coordinateDigest")
        ))
    }
}

fn canonical_refinement(relation: &Value) -> Option<String> {
    let mut lines = vec![
        format!(
            "relation {} {} source {}",
            ascii_token(string(relation, "id"))?,
            string(relation, "kind"),
            endpoint_text(&relation["source"])?
        ),
        format!("target {}", endpoint_text(&relation["target"])?),
        format!("epistemicStatus {}", string(relation, "epistemicStatus")),
        format!("provenance {}", string(relation, "provenance")),
    ];
    for evidence in array(relation, "evidenceRefs") {
        lines.push(format!(
            "evidenceRef {} {} sha256:{}",
            string(evidence, "kind"),
            ascii_token(string(evidence, "locator"))?,
            string(&evidence["digest"], "value")
        ));
    }
    lines.push("end".to_owned());
    Some(lines.join("\n"))
}

fn parse_refinement_block(
    lines: &[String],
    start_line: usize,
    file: &str,
) -> (Option<Value>, Vec<Value>) {
    let mut diagnostics = Vec::new();
    for (offset, raw) in lines.iter().enumerate() {
        if let Some(index) = raw.chars().position(|character| !character.is_ascii()) {
            diagnostics.push(refinement_error(
                file,
                start_line + offset,
                index + 1,
                "RELATION_NON_ASCII",
                "relation DSL v2 accepts ASCII source only",
            ));
        }
    }
    if !diagnostics.is_empty() {
        return (None, diagnostics);
    }
    let header = match tokenize(lines.first().map_or("", String::as_str)) {
        Ok(tokens) => tokens,
        Err(column) => {
            diagnostics.push(refinement_error(
                file,
                start_line,
                column,
                "RELATION_MALFORMED_TOKEN",
                "malformed escaped ASCII token",
            ));
            return (None, diagnostics);
        }
    };
    if header.first().map(|token| token.value.as_str()) != Some("relation")
        || header.get(1).is_none()
        || header.get(2).is_none()
        || header.get(3).map(|token| token.value.as_str()) != Some("source")
    {
        diagnostics.push(refinement_error(
            file,
            start_line,
            1,
            "RELATION_MALFORMED_HEADER",
            "expected relation <id> <kind> source <endpoint>",
        ));
        return (None, diagnostics);
    }
    let id = &header[1].value;
    let kind = &header[2];
    if !REFINEMENT_KINDS.contains(&kind.value.as_str()) {
        diagnostics.push(refinement_error(
            file,
            start_line,
            kind.column,
            "RELATION_UNKNOWN_KIND",
            format!("unknown refinement relation kind \"{}\"", kind.value),
        ));
    }
    let source = parse_endpoint(&header, 4, file, start_line, &mut diagnostics);
    let mut target = None;
    let mut epistemic = None;
    let mut provenance = None;
    let mut evidence_refs = Vec::new();
    let mut seen_evidence = BTreeSet::new();
    let mut previous_evidence: Option<String> = None;
    let mut stage = 0;
    let mut saw_end = false;
    for (offset, raw) in lines.iter().enumerate().skip(1) {
        let line = start_line + offset;
        let tokens = match tokenize(raw) {
            Ok(tokens) => tokens,
            Err(column) => {
                diagnostics.push(refinement_error(
                    file,
                    line,
                    column,
                    "RELATION_MALFORMED_TOKEN",
                    "malformed escaped ASCII token",
                ));
                continue;
            }
        };
        let Some(field) = tokens.first() else {
            continue;
        };
        if field.value == "end" {
            if tokens.len() != 1 {
                diagnostics.push(refinement_error(
                    file,
                    line,
                    field.column,
                    "RELATION_UNKNOWN_FIELD",
                    "end must be the only token on its line",
                ));
            }
            saw_end = true;
            if offset != lines.len() - 1 {
                diagnostics.push(refinement_error(
                    file,
                    line,
                    field.column,
                    "RELATION_UNKNOWN_FIELD",
                    "content after relation end",
                ));
            }
            break;
        }
        let expected_stage = match field.value.as_str() {
            "target" => 0,
            "epistemicStatus" => 1,
            "provenance" => 2,
            "evidenceRef" => 3,
            _ => {
                diagnostics.push(refinement_error(
                    file,
                    line,
                    field.column,
                    "RELATION_UNKNOWN_FIELD",
                    format!("unknown relation field \"{}\"", field.value),
                ));
                continue;
            }
        };
        if expected_stage != stage {
            diagnostics.push(refinement_error(
                file,
                line,
                field.column,
                "RELATION_FIELD_OUT_OF_ORDER",
                format!(
                    "relation field \"{}\" is out of canonical order",
                    field.value
                ),
            ));
        }
        let value = tokens.get(1);
        match field.value.as_str() {
            "target" => {
                if target.is_some() {
                    diagnostics.push(refinement_error(
                        file,
                        line,
                        field.column,
                        "RELATION_DUPLICATE_FIELD",
                        "duplicate target field",
                    ));
                }
                target = parse_endpoint(&tokens, 1, file, line, &mut diagnostics);
                stage = stage.max(1);
            }
            "epistemicStatus" => {
                if tokens.len() != 2
                    || value.is_none_or(|value| !EPISTEMIC_STATUSES.contains(&value.value.as_str()))
                {
                    diagnostics.push(refinement_error(
                        file,
                        line,
                        value.map_or(field.column, |value| value.column),
                        "RELATION_UNKNOWN_EPISTEMIC_STATUS",
                        format!(
                            "unknown epistemic status \"{}\"",
                            value.map_or("", |value| value.value.as_str())
                        ),
                    ));
                } else {
                    epistemic = value.map(|value| value.value.clone());
                }
                stage = stage.max(2);
            }
            "provenance" => {
                if tokens.len() != 2
                    || value.is_none_or(|value| !PROVENANCES.contains(&value.value.as_str()))
                {
                    diagnostics.push(refinement_error(
                        file,
                        line,
                        value.map_or(field.column, |value| value.column),
                        "RELATION_UNKNOWN_PROVENANCE",
                        format!(
                            "unknown relation provenance \"{}\"",
                            value.map_or("", |value| value.value.as_str())
                        ),
                    ));
                } else {
                    provenance = value.map(|value| value.value.clone());
                }
                stage = stage.max(3);
            }
            _ => {
                stage = 3;
                let [_, kind, locator, digest] = tokens.as_slice() else {
                    diagnostics.push(refinement_error(
                        file,
                        line,
                        field.column,
                        "RELATION_MALFORMED_EVIDENCE",
                        "expected evidenceRef <kind> <locator> sha256:<64-lowercase-hex>",
                    ));
                    continue;
                };
                if !EVIDENCE_KINDS.contains(&kind.value.as_str()) {
                    diagnostics.push(refinement_error(
                        file,
                        line,
                        kind.column,
                        "RELATION_UNKNOWN_EVIDENCE_KIND",
                        format!("unknown evidence kind \"{}\"", kind.value),
                    ));
                    continue;
                }
                if !sha256(&digest.value) {
                    diagnostics.push(refinement_error(
                        file,
                        line,
                        digest.column,
                        "RELATION_MALFORMED_DIGEST",
                        "evidence digest requires sha256:<64-lowercase-hex>",
                    ));
                    continue;
                }
                let key = format!("{}\0{}\0{}", kind.value, locator.value, &digest.value[7..]);
                if !seen_evidence.insert(key.clone()) {
                    diagnostics.push(refinement_error(
                        file,
                        line,
                        field.column,
                        "RELATION_DUPLICATE_EVIDENCE",
                        "duplicate evidenceRef",
                    ));
                } else if previous_evidence
                    .as_ref()
                    .is_some_and(|previous| previous > &key)
                {
                    diagnostics.push(refinement_error(
                        file,
                        line,
                        field.column,
                        "RELATION_EVIDENCE_OUT_OF_ORDER",
                        "evidenceRef entries must be in canonical ASCII order",
                    ));
                }
                previous_evidence = Some(key);
                evidence_refs.push(json!({"schemaVersion":1,"kind":kind.value,"locator":locator.value,"digest":{"algorithm":"sha256","value":&digest.value[7..]}}));
            }
        }
    }
    if !saw_end {
        diagnostics.push(refinement_error(
            file,
            start_line + lines.len().saturating_sub(1),
            1,
            "RELATION_MISSING_END",
            "relation block is missing end",
        ));
    }
    if evidence_refs.is_empty() {
        diagnostics.push(refinement_error(
            file,
            start_line,
            1,
            "RELATION_MISSING_EVIDENCE",
            "relation requires at least one evidenceRef",
        ));
    }
    if target.is_none()
        && !diagnostics
            .iter()
            .any(|item| item["code"] == "RELATION_INVALID_ENDPOINT")
    {
        diagnostics.push(refinement_error(
            file,
            start_line,
            1,
            "RELATION_MISSING_FIELD",
            "relation is missing target",
        ));
    }
    if epistemic.is_none()
        && !diagnostics
            .iter()
            .any(|item| item["code"] == "RELATION_UNKNOWN_EPISTEMIC_STATUS")
    {
        diagnostics.push(refinement_error(
            file,
            start_line,
            1,
            "RELATION_MISSING_FIELD",
            "relation is missing epistemicStatus",
        ));
    }
    if provenance.is_none()
        && !diagnostics
            .iter()
            .any(|item| item["code"] == "RELATION_UNKNOWN_PROVENANCE")
    {
        diagnostics.push(refinement_error(
            file,
            start_line,
            1,
            "RELATION_MISSING_FIELD",
            "relation is missing provenance",
        ));
    }
    if !diagnostics.is_empty() {
        return (None, diagnostics);
    }
    let relation = json!({"schemaVersion":1,"id":id,"kind":kind.value,"source":source,"target":target,"epistemicStatus":epistemic,"provenance":provenance,"evidenceRefs":evidence_refs});
    if id.is_empty()
        || array(&relation, "evidenceRefs").any(|evidence| string(evidence, "locator").is_empty())
    {
        diagnostics.push(refinement_error(
            file,
            start_line,
            1,
            "RELATION_SCHEMA_INVALID",
            "String must contain at least 1 character(s)",
        ));
        return (None, diagnostics);
    }
    if canonical_refinement(&relation).as_deref() != Some(lines.join("\n").as_str()) {
        diagnostics.push(refinement_error(
            file,
            start_line,
            1,
            "RELATION_NON_CANONICAL_ENCODING",
            "relation block must use the canonical ASCII token spelling and whitespace",
        ));
        return (None, diagnostics);
    }
    (Some(relation), diagnostics)
}

fn starts_block(line: &str) -> bool {
    line.split_once(js_whitespace)
        .is_some_and(|(kind, _)| kind == "relation" || crate::BLOCK_KINDS.contains(&kind))
}

fn parse_refinements(lines: &[String], file: &str) -> (Vec<Value>, Vec<Value>, Vec<usize>) {
    let mut relations = BTreeMap::new();
    let mut diagnostics = Vec::new();
    let mut consumed = Vec::new();
    let mut duplicates = BTreeSet::new();
    let mut index = 0;
    while index < lines.len() {
        if !lines[index].starts_with("relation ") {
            index += 1;
            continue;
        }
        let start = index;
        while index < lines.len() {
            if index > start && starts_block(&lines[index]) {
                break;
            }
            consumed.push(index);
            let end = lines[index] == "end";
            index += 1;
            if end {
                break;
            }
        }
        let (relation, errors) = parse_refinement_block(&lines[start..index], start + 1, file);
        diagnostics.extend(errors);
        if let Some(relation) = relation {
            let id = string(&relation, "id").to_owned();
            match relations.entry(id.clone()) {
                Entry::Occupied(_) => {
                    duplicates.insert(id.clone());
                    diagnostics.push(refinement_error(
                        file,
                        start + 1,
                        10,
                        "RELATION_DUPLICATE_ID",
                        format!("duplicate relation id \"{id}\""),
                    ));
                }
                Entry::Vacant(entry) => {
                    entry.insert(relation);
                }
            }
        }
    }
    let relations = relations
        .into_iter()
        .filter(|(id, _)| !duplicates.contains(id))
        .map(|(_, relation)| relation)
        .collect();
    (relations, diagnostics, consumed)
}
