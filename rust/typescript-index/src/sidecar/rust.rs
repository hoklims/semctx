//! Structural observations only. Imports and calls need a separate resolver.
mod layout;
use super::{Coordinates, Result, SidecarParts, append_batch, array, canonical_facts, scope, text};
use semctx_rust_extract::{RustSource, extract_rust};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Observations {
    symbols: Vec<Value>,
    limits: BTreeMap<String, usize>,
}

fn extract(files: &[RustSource]) -> Result<BTreeMap<String, Observations>> {
    let mut by_path: BTreeMap<_, _> = files
        .iter()
        .map(|f| (f.rel_path.clone(), Observations::default()))
        .collect();
    let mut report = extract_rust(files).map_err(|e| format!("Rust extraction: {e}"))?;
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

fn facts(
    path: &str,
    repository: &str,
    member: Option<&layout::Membership>,
    symbols: &[Value],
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
    let at = json!([{"filePath":path,"startLine":1,"sourceKind":source_kind}]);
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
    let test_id = format!("test:{path}");
    if !test && !tests.is_empty() {
        result.push(json!({"factType":"node","id":test_id,"kind":"test","name":format!("{leaf} inline tests"),"filePath":path,
            "evidence":[{"filePath":path,"startLine":1,"sourceKind":"test"}],"tags":[],"metadata":{"language":"rust","testKind":"inline"}}));
        result.push(json!({"factType":"edge","from":test_id,"to":module,"kind":"belongs_to","evidence":at,"metadata":{}}));
    }
    let mut groups = BTreeMap::<String, Vec<_>>::new();
    for symbol in symbols {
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
    for (base, group) in groups {
        // Distinct impl blocks for the same type share the public symbol.
        // Keep all of their evidence. Never merge across test or cfg scopes.
        let merge_impls = group.len() > 1
            && group.iter().all(|(item, _)| {
                item["rustKind"] == "impl_item"
                    && !in_context(item, &conditions)
                    && in_context(item, &tests) == in_context(group[0].0, &tests)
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
            let test_context = test || in_context(symbol, &tests);
            let conditional = in_context(symbol, &conditions);
            let role = text(symbol, "kind")?;
            let range = &symbol["range"];
            let members = if merge_impls {
                &group[..]
            } else {
                &group[i..=i]
            };
            let evidence=members.iter().map(|(item,_)|json!({"filePath":path,"startLine":item["range"]["startLine"],
                "endLine":item["range"]["endLine"],"sourceKind":if test_context{"test"}else{"code"}})).collect::<Vec<_>>();
            let exported =
                verified && !conditional && !test_context && symbol["visibility"] == "pub";
            let mut node = json!({"factType":"node","id":id,"kind":role,"name":symbol["name"],"filePath":path,"exported":exported,
                "evidence":evidence,"tags":[],"metadata":{"language":"rust","scope":scope,"rustKind":symbol["rustKind"],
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
    Ok(result)
}

pub(super) fn append(
    parts: &mut SidecarParts,
    input: &mut BTreeMap<String, Value>,
    repository: &str,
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
    let mut observations = extract(&files)?;
    let membership = layout::resolve(capture, &files, &observations)?;
    let producer = Coordinates {
        config: coords.config.clone(),
        schema: coords.schema.clone(),
        producer: json!({"identity":"@semantic-context/rust-extract/experimental-native","version":env!("CARGO_PKG_VERSION")}),
    };
    for (file, record) in files.iter().zip(selected) {
        let path = &file.rel_path;
        let item = observations.remove(path).ok_or("missing Rust file")?;
        let source = json!({"relPath":path,"role":record["role"],"language":"rust","content":file.source.replace("\r\n","\n")});
        let file_scope = scope(repository, &[path], &source, "rust", None)?;
        let failed = item.limits.contains_key("parse-error");
        let mut reasons = vec!["RUST_STRUCTURE_ONLY".to_owned()];
        if membership.get(path).is_none_or(|m| m.ambiguous) {
            reasons.push("RUST_CRATE_MEMBERSHIP_UNPROVEN".into());
        }
        reasons.extend(
            item.limits
                .iter()
                .map(|(reason, count)| format!("{reason}:{count}")),
        );
        if !failed {
            let offset = parts.profiles.len();
            append_batch(
                parts,
                &producer,
                file_scope.clone(),
                canonical_facts(facts(
                    path,
                    repository,
                    membership.get(path),
                    &item.symbols,
                )?)?,
            )?;
            for profile in &mut parts.profiles[offset..] {
                profile["resolutionSemantics"] = json!("rust-structural-v1");
                profile["completenessClaim"] = json!("partial");
            }
        }
        parts.ledger.push(
            json!({"candidateIdentity":format!("rust:{path}"),"scope":file_scope,
            "selectionDecision":"selected","analysisOutcome":if failed {"failed"}else{"analyzed"},
            "selectionReasons":[],"analysisReasons":reasons,"selectedProducer":producer.producer}),
        );
        if input.insert(path.to_owned(), source).is_some() {
            return Err("duplicate Rust file".into());
        }
    }
    Ok(())
}
