//! Structural observations only. Imports and calls need a separate resolver.
mod layout;
mod markers;
use super::{
    ArtifactScopes, Coordinates, Result, SidecarParts, append_batch, array, canonical_facts, scope,
    text,
};
use semctx_rust_extract::{RustSource, extract_rust, extract_rust_for_index};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_RUST_MARKER_EXCERPT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Observations {
    symbols: Vec<Value>,
    limits: BTreeMap<String, usize>,
}

fn extract(files: &[RustSource], ordinary: bool) -> Result<BTreeMap<String, Observations>> {
    let mut by_path: BTreeMap<_, _> = files
        .iter()
        .map(|f| (f.rel_path.clone(), Observations::default()))
        .collect();
    let mut report = if ordinary {
        extract_rust_for_index(files)
    } else {
        extract_rust(files)
    }
    .map_err(|e| format!("Rust extraction: {e}"))?;
    for key in ["symbols", "limitations", "queries"] {
        for row in report[key]
            .as_array_mut()
            .ok_or("missing Rust observations")?
            .drain(..)
        {
            let item = by_path
                .get_mut(text(&row, "relPath")?)
                .ok_or("foreign Rust observation")?;
            if key == "symbols" {
                item.symbols.push(row);
            } else {
                let kind = text(&row, "kind")?;
                let reason = if key == "queries" {
                    format!("unresolved-{kind}")
                } else {
                    kind.to_owned()
                };
                *item.limits.entry(reason).or_default() += 1;
            }
        }
    }
    Ok(by_path)
}

fn in_context(symbol: &Value, containers: &[(u64, u64)]) -> bool {
    let range = &symbol["range"];
    containers.iter().any(|&(start, end)| {
        range["startOffset"].as_u64().is_some_and(|p| p >= start)
            && range["endOffset"].as_u64().is_some_and(|p| p <= end)
    })
}

fn facts<'a>(
    path: &str,
    repository: &str,
    member: Option<&layout::Membership>,
    symbols: &'a [Value],
    ordinary_source: Option<&str>,
    repeated_bytes_left: &mut usize,
) -> Result<Vec<Value>> {
    let verified = member.is_some_and(|entry| !entry.ambiguous);
    let test = member.is_some_and(|entry| entry.test && !entry.ambiguous);
    let (kind, prefix, source_kind) = if test {
        ("test", "test", "test")
    } else {
        ("module", "mod", "code")
    };
    let module = format!("{prefix}:{path}");
    let leaf = path.rsplit('/').next().ok_or("empty Rust file name")?;
    let at = if ordinary_source.is_some() {
        json!([{"filePath":path,"sourceKind":source_kind}])
    } else {
        json!([{"filePath":path,"startLine":1,"sourceKind":source_kind}])
    };
    let mut result = vec![
        json!({"factType":"node","id":module,"kind":kind,"name":leaf,"filePath":path,
            "evidence":at,"tags":[],"metadata":{"language":"rust","cargoTarget":verified}}),
        json!({"factType":"edge","from":module,"to":repository,"kind":"belongs_to","evidence":at,"metadata":{}}),
    ];
    if let Some(entry) = member {
        result.extend(entry.links.iter().cloned());
    }
    let mut conditions = Vec::new();
    let mut tests = Vec::new();
    // The historical navigation extractor only records outer attributes.
    // An ordinary index has the parsed context for every symbol, including
    // guards inherited through blocks that have no declaration of their own.
    if ordinary_source.is_none() {
        for symbol in symbols {
            let start = symbol["range"]["startOffset"]
                .as_u64()
                .ok_or("missing Rust start")?;
            let end = symbol["range"]["endOffset"]
                .as_u64()
                .ok_or("missing Rust end")?;
            if layout::conditional(symbol) {
                conditions.push((start, end));
            }
            if layout::attribute(symbol, "cfg(test)]") || symbol["kind"] == "test" {
                tests.push((start, end));
            }
        }
    }
    let enabled =
        |symbol: &&Value| ordinary_source.is_none() || symbol["inheritedConditional"] != true;
    let is_test = |symbol: &Value| symbol["inheritedTest"] == true || in_context(symbol, &tests);
    let test_id = format!("test:{path}");
    if !test && symbols.iter().filter(enabled).any(is_test) {
        result.push(json!({"factType":"node","id":test_id,"kind":"test","name":format!("{leaf} inline tests"),"filePath":path,
            "evidence":[{"filePath":path,"startLine":1,"sourceKind":"test"}],"tags":[],"metadata":{"language":"rust","testKind":"inline"}}));
        result.push(json!({"factType":"edge","from":test_id,"to":module,"kind":"belongs_to","evidence":at,"metadata":{}}));
    }
    let mut groups = BTreeMap::<String, Vec<_>>::new();
    for symbol in symbols.iter().filter(enabled) {
        let scope = array(symbol, "scope")?
            .iter()
            .map(|part| part.as_str().ok_or("invalid Rust scope"))
            .collect::<std::result::Result<Vec<_>, _>>()?
            .join(".");
        let name = text(symbol, "name")?;
        let role = text(symbol, "kind")?;
        let qualified = if scope.is_empty() {
            name.to_owned()
        } else {
            format!("{scope}.{name}")
        };
        let base = format!("sym:{role}:{path}:{qualified}");
        groups.entry(base).or_default().push((symbol, scope));
    }
    let mut keys = BTreeSet::new();
    let mut spans = Vec::new();
    for (base, group) in groups {
        // Distinct impl blocks for the same type share the public symbol.
        // Keep all of their evidence. Never merge across test or cfg scopes.
        let merge_impls = group.len() > 1
            && group.iter().all(|(item, _)| {
                item["rustKind"] == "impl_item"
                    && !in_context(item, &conditions)
                    && is_test(item) == is_test(group[0].0)
            });
        for (i, (symbol, scope)) in group.iter().enumerate() {
            if merge_impls && i > 0 {
                break;
            }
            let id = if group.len() == 1 || merge_impls {
                base.clone()
            } else {
                format!("{base}#{}", i + 1)
            };
            if !keys.insert(id.clone()) {
                return Err("duplicate Rust symbol identity".into());
            }
            let test_context = test || is_test(symbol);
            let conditional = in_context(symbol, &conditions);
            let role = text(symbol, "kind")?;
            let range = &symbol["range"];
            let members = if merge_impls {
                &group[..]
            } else {
                &group[i..=i]
            };
            let source_kind = if test_context { "test" } else { "code" };
            let mut evidence_for = |item: &'a Value| {
                let span = &item["range"];
                if ordinary_source.is_some() {
                    spans.push((source_kind, span));
                }
                json!({"filePath":path,"startLine":span["startLine"],
                    "endLine":span["endLine"],"sourceKind":source_kind})
            };
            let members = members.iter().map(|(item, _)| *item);
            let evidence = members.clone().map(&mut evidence_for).collect::<Vec<_>>();
            // Navigation can retain otherwise unproven declarations. Never
            // promote their documentation to facts about the repository.
            let tags = if ordinary_source.is_some() && verified {
                markers::emit(members, &id, evidence_for, &mut result)?
            } else {
                Vec::new()
            };
            let exported = verified
                && member.is_some_and(|entry| !entry.hidden)
                && !conditional
                && !test_context
                && symbol["visibility"] == "pub";
            let mut node = json!({"factType":"node","id":id,"kind":role,"name":symbol["name"],"filePath":path,"exported":exported,
                "evidence":evidence,"tags":tags,"metadata":{"language":"rust","scope":scope,"rustKind":symbol["rustKind"],
                "visibility":symbol["visibility"],"testContext":test_context,"conditional":conditional,"cargoTarget":verified,
                "startOffset":range["startOffset"],"endOffset":range["endOffset"]}});
            if merge_impls {
                let fields = node["metadata"]
                    .as_object_mut()
                    .ok_or("missing Rust metadata")?;
                fields.remove("startOffset");
                fields.remove("endOffset");
            }
            result.push(node);
            result.push(json!({"factType":"edge","kind":"declares","from":if test_context{&test_id}else{&module},"to":id,"metadata":{},"evidence":evidence}));
        }
    }
    if let Some(source) = ordinary_source {
        bind_ranges(source, &spans, &mut result, repeated_bytes_left)?;
    }
    Ok(result)
}

// Rust grammar offsets are in UTF-16. Resolve all of a file's coordinates
// once, including supplementary characters, comments and repeated impl blocks.
fn bind_ranges(
    source: &str,
    spans: &[(&str, &Value)],
    facts: &mut [Value],
    repeated_bytes_left: &mut usize,
) -> Result<()> {
    let mut bytes = Vec::with_capacity(source.len() + 1);
    for (pos, ch) in source.char_indices() {
        bytes.push(pos);
        if ch.len_utf16() == 2 {
            bytes.push(usize::MAX);
        }
    }
    bytes.push(source.len());
    let offset = |n: &Value| {
        n.as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .and_then(|i| bytes.get(i))
            .copied()
            .filter(|v| *v != usize::MAX)
            .ok_or("invalid Rust symbol offset")
    };
    let mut excerpts = BTreeMap::new();
    for &(source_kind, span) in spans {
        let key = (
            source_kind,
            span["startLine"].as_u64(),
            span["endLine"].as_u64(),
        );
        let snippet = source
            .get(offset(&span["startOffset"])?..offset(&span["endOffset"])?)
            .ok_or("invalid Rust symbol range")?;
        // Evidence IDs are line-based. Ambiguous lines retain coordinates,
        // never the excerpt of an arbitrary declaration on the same line.
        let (prior, uses) = excerpts.entry(key).or_insert((Some(snippet), 0_usize));
        if prior.is_some_and(|s| !std::ptr::eq(s, snippet) && s != snippet) {
            *prior = None;
        }
        *uses += 1;
    }
    // Each additional marker in one comment would copy its full text into
    // a node and an edge. Count before allocating and across all Rust files.
    // Ambiguous line ranges keep coordinates only, so they cost no copies.
    for (excerpt, uses) in excerpts.values() {
        if let Some(text) = excerpt {
            let extra = (uses - 1).saturating_mul(2).saturating_mul(text.len());
            *repeated_bytes_left = repeated_bytes_left
                .checked_sub(extra)
                .ok_or("repeated Rust excerpts exceed the capture byte limit")?;
        }
    }
    for fact in facts {
        if fact["factType"] == "node" && fact["metadata"].get("startOffset").is_some() {
            for (off, key) in [("startOffset", "startByte"), ("endOffset", "endByte")] {
                fact["metadata"][key] = json!(offset(&fact["metadata"][off])?);
            }
        }
        for item in fact["evidence"]
            .as_array_mut()
            .ok_or("missing Rust evidence")?
        {
            let key = (
                text(item, "sourceKind")?,
                item["startLine"].as_u64(),
                item["endLine"].as_u64(),
            );
            if let Some((Some(excerpt), _)) = excerpts.get(&key) {
                item["excerpt"] = json!(excerpt);
            }
        }
    }
    Ok(())
}

pub(super) fn append(
    parts: &mut SidecarParts,
    input: &mut BTreeMap<String, Value>,
    artifacts: &ArtifactScopes<'_>,
    coords: &Coordinates,
    discovery: &Value,
    capture: &crate::CapturedSources,
) -> Result<()> {
    let selected = array(discovery, "files")?
        .iter()
        .filter(|f| f["language"] == "rust")
        .collect::<Vec<_>>();
    if selected.is_empty() {
        return Ok(());
    }
    let files = selected
        .iter()
        .map(|f| {
            Ok(RustSource {
                rel_path: text(f, "relPath")?.into(),
                source: text(f, "content")?.into(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let mut observations = extract(&files, capture.mixed())?;
    let selected_tests = selected
        .iter()
        .filter(|f| capture.mixed() && f["role"] == "test")
        .map(|f| text(f, "relPath"))
        .collect::<Result<BTreeSet<_>>>()?;
    let membership = layout::resolve(capture, &files, &observations, &selected_tests)?;
    let producer = Coordinates {
        config: coords.config.clone(),
        schema: coords.schema.clone(),
        producer: json!({"identity":"@semantic-context/rust-extract/experimental-native","version":env!("CARGO_PKG_VERSION")}),
    };
    // Dedicated budget for duplicated Rust marker excerpts, independent of ordinary capture limits.
    let mut repeated_bytes_left = MAX_RUST_MARKER_EXCERPT_BYTES;
    for (file, record) in files.iter().zip(selected) {
        let path = &file.rel_path;
        let item = observations.remove(path).ok_or("missing Rust file")?;
        let source = json!({"relPath":path,"role":record["role"],"language":"rust","content":file.source.replace("\r\n","\n")});
        let member = membership.get(path);
        let edition = member
            .filter(|m| !m.ambiguous && capture.mixed())
            .map(|m| m.edition.as_str());
        let failed = item.limits.contains_key("parse-error");
        let unsupported = !failed && capture.mixed() && edition.is_none();
        let file_scope = if failed || unsupported {
            scope(artifacts.repository, &[path], &source, "rust", edition)?
        } else if capture.mixed() && member.is_some_and(|m| m.test) && source["role"] != "test" {
            // Cargo may establish test membership outside the test globs.
            // Bind facts, profiles and the ledger to that same effective role.
            // The input manifest still records the original discovery.
            let mut effective = source.clone();
            effective["role"] = json!("test");
            artifacts.for_file(path, &effective, "rust", edition)?
        } else {
            artifacts.for_file(path, &source, "rust", edition)?
        };
        let mut reasons = vec!["RUST_STRUCTURE_ONLY".to_owned()];
        if failed && capture.mixed() {
            reasons.insert(0, "PRODUCER_FAILED".into());
        } else if capture.mixed() && member.is_some_and(|m| m.ambiguous) {
            reasons.push("RUST_TARGET_WORLD_AMBIGUOUS".into());
        } else if member.is_none_or(|m| m.ambiguous) {
            reasons.push("RUST_CRATE_MEMBERSHIP_UNPROVEN".into());
        }
        reasons.extend(
            item.limits
                .iter()
                .map(|(reason, count)| format!("{reason}:{count}")),
        );
        if !failed && !unsupported {
            let offset = parts.profiles.len();
            append_batch(
                parts,
                &producer,
                file_scope.clone(),
                canonical_facts(facts(
                    path,
                    artifacts.repository,
                    membership.get(path),
                    &item.symbols,
                    capture.mixed().then_some(file.source.as_str()),
                    &mut repeated_bytes_left,
                )?)?,
            )?;
            for profile in &mut parts.profiles[offset..] {
                profile["resolutionSemantics"] = json!("rust-structural-v1");
                profile["completenessClaim"] = json!("partial");
            }
        }
        let mut entry = json!({"candidateIdentity":format!("rust:{path}"),"scope":file_scope,
            "selectionDecision":"selected","analysisOutcome":if failed {"failed"}else if unsupported {"unsupported"}else{"analyzed"},
            "selectionReasons":[],"analysisReasons":reasons});
        if !unsupported {
            entry["selectedProducer"] = producer.producer.clone();
        }
        parts.ledger.push(entry);
        if input.insert(path.to_owned(), source).is_some() {
            return Err("duplicate Rust file".into());
        }
    }
    Ok(())
}
