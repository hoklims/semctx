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
use std::path::Path;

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
    let mut private_mods = Vec::new();
    for symbol in symbols {
        if symbol["rustKind"] == "mod_item" && symbol["visibility"] != "pub" {
            let start = symbol["range"]["startOffset"]
                .as_u64()
                .ok_or("missing Rust start")?;
            let end = symbol["range"]["endOffset"]
                .as_u64()
                .ok_or("missing Rust end")?;
            if start < end {
                private_mods.push((start, end));
            }
        }
    }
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
            let in_private_mod = members.clone().any(|item| in_context(item, &private_mods));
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
                && !in_private_mod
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
            if capture.mixed() && member.is_none() && has_unsupported_edition(capture, path) {
                reasons.push("RUST_EDITION_UNSUPPORTED".into());
            } else {
                reasons.push("RUST_CRATE_MEMBERSHIP_UNPROVEN".into());
            }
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

fn valid_package_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn valid_package_version(value: &str) -> bool {
    let suffix = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    };
    let (version, build) = value
        .split_once('+')
        .map_or((value, None), |(v, b)| (v, Some(b)));
    let (core, pre) = version
        .split_once('-')
        .map_or((version, None), |(v, p)| (v, Some(p)));
    let mut parts = core.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
    }) && parts.next().is_none()
        && pre.is_none_or(suffix)
        && build.is_none_or(suffix)
}

fn manifest_table(
    all: &BTreeMap<String, toml::Table>,
    root: &str,
    package: &toml::Table,
    field: &str,
) -> Option<Option<String>> {
    let Some(value) = package.get(field) else {
        return Some(None);
    };
    if let Some(s) = value.as_str() {
        return Some(Some(s.to_owned()));
    }
    let inherited = value.as_table()?;
    if inherited.len() != 1 || inherited.get("workspace")?.as_bool() != Some(true) {
        return None;
    }
    let mut owner = None;
    let mut ancestor = root;
    loop {
        if let Some(ws) = all.get(ancestor).and_then(|m| m.get("workspace"))
            && let Some(fields) = ws.get("package").and_then(toml::Value::as_table)
        {
            let member = root[ancestor.len()..].trim_start_matches('/');
            let declared = member.is_empty()
                || ws
                    .get("members")
                    .and_then(toml::Value::as_array)
                    .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(member)));
            if declared && owner.replace(fields).is_some() {
                return None;
            }
        }
        if ancestor.is_empty() {
            break;
        }
        ancestor = ancestor.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
    match owner?.get(field) {
        None => Some(None),
        Some(v) => v.as_str().map(|s| Some(s.to_owned())),
    }
}

fn confined_target_rel(raw: &str) -> Option<String> {
    if raw.starts_with('/')
        || raw.contains(['\\', ':', '\0', '\r', '\n'])
        || matches!(raw.rsplit('/').next()?, "" | "." | "..")
    {
        return None;
    }
    let mut parts = Vec::new();
    for component in raw.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn is_package_target(manifest: &toml::Table, pkg: &toml::Table, rel: &str) -> bool {
    let enabled = |key: &str| pkg.get(key).is_none_or(|v| v.as_bool() == Some(true));
    if let Some(lib) = manifest.get("lib").and_then(|t| t.get("path")) {
        if lib.as_str().and_then(confined_target_rel).as_deref() == Some(rel) {
            return true;
        }
    } else if enabled("autolib") && rel == "src/lib.rs" {
        return true;
    }
    for (kind, dir, flag) in [
        ("bin", "src/bin/", "autobins"),
        ("test", "tests/", "autotests"),
        ("example", "examples/", "autoexamples"),
        ("bench", "benches/", "autobenches"),
    ] {
        let mut explicit = false;
        for item in manifest
            .get(kind)
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
        {
            if item
                .get("path")
                .and_then(toml::Value::as_str)
                .and_then(confined_target_rel)
                .as_deref()
                == Some(rel)
            {
                return true;
            }
            if kind == "bin"
                && item
                    .get("path")
                    .and_then(toml::Value::as_str)
                    .and_then(confined_target_rel)
                    .as_deref()
                    == Some("src/main.rs")
            {
                explicit = true;
            }
        }
        if !enabled(flag) {
            continue;
        }
        if kind == "bin" && !explicit && rel == "src/main.rs" {
            return true;
        }
        if rel
            .strip_prefix(dir)
            .is_some_and(|tail| !tail.strip_suffix("/main.rs").unwrap_or(tail).contains('/'))
        {
            return true;
        }
    }
    false
}

fn has_unsupported_edition(capture: &crate::CapturedSources, path: &str) -> bool {
    let mut manifests = BTreeMap::new();
    for (name, content) in &capture.files {
        let candidate = Path::new(name);
        if candidate.file_name().and_then(|s| s.to_str()) != Some("Cargo.toml") {
            continue;
        }
        let Some(root) = candidate
            .parent()
            .and_then(|p| p.strip_prefix(capture.root()).ok())
            .and_then(Path::to_str)
        else {
            continue;
        };
        if let Ok(table) = content.parse::<toml::Table>() {
            manifests.insert(root.replace('\\', "/"), table);
        }
    }
    let mut dir = path.rsplit_once('/').map_or("", |(parent, _)| parent);
    loop {
        if let Some(manifest) = manifests.get(dir)
            && let Some(pkg) = manifest.get("package").and_then(toml::Value::as_table)
        {
            let rel = if dir.is_empty() {
                path
            } else {
                path.strip_prefix(dir)
                    .and_then(|tail| tail.strip_prefix('/'))
                    .unwrap_or(path)
            };
            let valid_identity = pkg
                .get("name")
                .and_then(toml::Value::as_str)
                .is_some_and(valid_package_name)
                && manifest_table(&manifests, dir, pkg, "version")
                    .flatten()
                    .as_deref()
                    .is_some_and(valid_package_version);
            if !valid_identity || !is_package_target(manifest, pkg, rel) {
                return false;
            }
            return match manifest_table(&manifests, dir, pkg, "edition")
                .as_ref()
                .map(|inner| inner.as_deref())
            {
                Some(Some("2018" | "2021" | "2024")) => false,
                Some(Some(_)) | Some(None) => true,
                None => false,
            };
        }
        if dir.is_empty() {
            break;
        }
        dir = dir.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_inline_mod_suppresses_exported_on_nested_pub_symbols() -> Result<()> {
        let source = r#"
pub fn top_level() {}
mod hidden {
    pub fn leaked() {}
    pub mod nested {
        pub struct HiddenType;
        impl HiddenType {
            pub fn method() {}
        }
    }
}
pub(crate) mod crate_only {
    pub fn internal() {}
}
pub mod public {
    pub fn exposed() {}
}
"#;
        let file = RustSource {
            rel_path: "src/lib.rs".into(),
            source: source.into(),
        };
        let observed = extract(std::slice::from_ref(&file), true)?;
        let member = layout::Membership {
            edition: "2021".into(),
            ..Default::default()
        };
        let mut repeated = MAX_RUST_MARKER_EXCERPT_BYTES;
        let emitted = facts(
            "src/lib.rs",
            "repo:test",
            Some(&member),
            &observed["src/lib.rs"].symbols,
            Some(source),
            &mut repeated,
        )?;
        let exported = |id: &str| {
            emitted
                .iter()
                .find(|fact| fact["factType"] == "node" && fact["id"] == id)
                .and_then(|fact| fact["exported"].as_bool())
                .unwrap_or_else(|| panic!("missing node {id}"))
        };
        assert!(exported("sym:function:src/lib.rs:top_level"));
        assert!(exported("sym:function:src/lib.rs:public.exposed"));
        assert!(!exported("sym:function:src/lib.rs:hidden.leaked"));
        assert!(!exported("sym:type:src/lib.rs:hidden.nested.HiddenType"));
        assert!(!exported(
            "sym:function:src/lib.rs:hidden.nested.impl HiddenType.method"
        ));
        assert!(!exported("sym:function:src/lib.rs:crate_only.internal"));
        Ok(())
    }

    #[test]
    fn emits_distinct_unsupported_edition_and_unproven_membership_reasons() -> Result<()> {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::acquire::normal_root(temp.path().canonicalize().unwrap())?;
        let entries = [
            (
                "crates/old/Cargo.toml",
                "[package]\nname = \"old\"\nversion = \"0.1.0\"\nedition = \"2015\"\n",
            ),
            ("crates/old/src/lib.rs", "pub fn old_api() {}\n"),
            ("crates/old/src/orphan.rs", "pub fn orphan_old() {}\n"),
            (
                "crates/no_edition/Cargo.toml",
                "[package]\nname = \"no_edition\"\nversion = \"0.1.0\"\n",
            ),
            ("crates/no_edition/src/lib.rs", "pub fn implicit_2015() {}\n"),
            (
                "crates/modern/Cargo.toml",
                "[package]\nname = \"modern\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("crates/modern/src/lib.rs", "pub fn modern_api() {}\n"),
            ("crates/modern/src/orphan.rs", "pub fn orphan_modern() {}\n"),
        ];
        let mut candidates = Vec::new();
        let mut files = Vec::new();
        for (path, content) in entries {
            let full = root.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(&full, content).unwrap();
            if path.ends_with(".rs") {
                candidates.push(json!({
                    "relPath": path,
                    "language": "rust",
                    "selectionDecision": "selected",
                    "reason": "SELECTED"
                }));
                files.push(json!({
                    "relPath": path,
                    "language": "rust",
                    "role": "source",
                    "content": content
                }));
            } else {
                candidates.push(json!({
                    "relPath": path,
                    "language": "unknown",
                    "selectionDecision": "excluded",
                    "analysisOutcome": "not_applicable",
                    "reason": "INCLUDE_MISS"
                }));
            }
        }
        let config = json!({
            "repositoryRoot": root,
            "version": 2,
            "selectionMode": "globs-v1",
            "languages": {"rust": "on"}
        });
        let discovery = json!({"candidates": candidates, "files": files, "dependencies": []});
        let capture = crate::acquire::retain_mixed(&root, &config, &discovery, true, false)?;
        let mut parts = SidecarParts::default();
        let mut inputs = BTreeMap::new();
        append(
            &mut parts,
            &mut inputs,
            &ArtifactScopes {
                repository: "repo:test",
                units: None,
                root_package: false,
            },
            &Coordinates {
                config: "cfg".into(),
                schema: "schema".into(),
                producer: json!({}),
            },
            &discovery,
            &capture,
        )?;
        let entry = |path: &str| {
            parts
                .ledger
                .iter()
                .find(|row| row["candidateIdentity"] == format!("rust:{path}"))
                .unwrap_or_else(|| panic!("missing ledger row {path}"))
        };
        assert_eq!(entry("crates/old/src/lib.rs")["analysisOutcome"], "unsupported");
        assert!(
            entry("crates/old/src/lib.rs")["analysisReasons"]
                .as_array()
                .unwrap()
                .contains(&json!("RUST_EDITION_UNSUPPORTED"))
        );
        assert!(
            !entry("crates/old/src/lib.rs")["analysisReasons"]
                .as_array()
                .unwrap()
                .contains(&json!("RUST_CRATE_MEMBERSHIP_UNPROVEN"))
        );
        assert_eq!(
            entry("crates/no_edition/src/lib.rs")["analysisOutcome"],
            "unsupported"
        );
        assert!(
            entry("crates/no_edition/src/lib.rs")["analysisReasons"]
                .as_array()
                .unwrap()
                .contains(&json!("RUST_EDITION_UNSUPPORTED"))
        );
        assert_eq!(entry("crates/old/src/orphan.rs")["analysisOutcome"], "unsupported");
        assert!(
            entry("crates/old/src/orphan.rs")["analysisReasons"]
                .as_array()
                .unwrap()
                .contains(&json!("RUST_CRATE_MEMBERSHIP_UNPROVEN"))
        );
        assert_eq!(
            entry("crates/modern/src/orphan.rs")["analysisOutcome"],
            "unsupported"
        );
        assert!(
            entry("crates/modern/src/orphan.rs")["analysisReasons"]
                .as_array()
                .unwrap()
                .contains(&json!("RUST_CRATE_MEMBERSHIP_UNPROVEN"))
        );
        assert_eq!(entry("crates/modern/src/lib.rs")["analysisOutcome"], "analyzed");
        Ok(())
    }
}
