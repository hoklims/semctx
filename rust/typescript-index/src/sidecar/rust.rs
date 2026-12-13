//! Structural observations only. Imports and calls need a separate resolver.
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

fn facts(path: &str, repository: &str, test: bool, symbols: &[Value]) -> Result<Vec<Value>> {
    let module = format!("mod:{path}");
    let leaf = path.rsplit('/').next().ok_or("empty Rust file name")?;
    let kind = if test { "test" } else { "code" };
    let at = json!([{"filePath":path,"startLine":1,"sourceKind":kind}]);
    let mut result = vec![
        json!({"factType":"node","id":module,"kind":"module","name":leaf,"filePath":path,
            "evidence":at,"tags":[],"metadata":{"language":"rust"}}),
        json!({"factType":"edge","from":module,"to":repository,"kind":"belongs_to","evidence":at,"metadata":{}}),
    ];
    let mut keys = BTreeSet::new();
    for symbol in symbols {
        let start = symbol["range"]["startLine"]
            .as_u64()
            .ok_or("missing Rust start")?;
        let end = symbol["range"]["endLine"]
            .as_u64()
            .ok_or("missing Rust end")?;
        let offset = symbol["range"]["startOffset"]
            .as_u64()
            .ok_or("missing Rust offset")?;
        let scope = array(symbol, "scope")?
            .iter()
            .map(|part| part.as_str().ok_or("invalid Rust scope"))
            .collect::<std::result::Result<Vec<_>, _>>()?
            .join("::");
        let name = text(symbol, "name")?;
        let role = text(symbol, "kind")?;
        let id = format!("sym:rust:{role}:{path}:{scope}:{name}:{offset}");
        if !keys.insert(id.clone()) {
            return Err("duplicate Rust symbol identity".into());
        }
        let evidence = json!([{"filePath":path,"startLine":start,"endLine":end,"sourceKind":if role=="test"{"test"}else{kind}}]);
        result.push(json!({"factType":"node","id":id,"kind":role,"name":name,"filePath":path,
            "evidence":evidence,"tags":[],"metadata":{"language":"rust","scope":scope,"syntax":symbol["rustKind"],"visibility":symbol["visibility"]}}));
        result.push(json!({"factType":"edge","kind":"declares","from":module,"to":id,"metadata":{},"evidence":evidence}));
    }
    Ok(result)
}

pub(super) fn append(
    parts: &mut SidecarParts,
    input: &mut BTreeMap<String, Value>,
    repository: &str,
    coords: &Coordinates,
    discovery: &Value,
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
                    record["role"] == "test",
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
