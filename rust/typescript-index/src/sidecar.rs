use crate::CapturedSources;
use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
#[cfg(feature = "partial-index")]
mod partial;
#[cfg(feature = "partial-rust")]
mod rust;

type Result<T> = std::result::Result<T, String>;

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key].as_str().ok_or_else(|| format!("missing {key}"))
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value]> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing {key}"))
}

fn utf16_sort<T>(values: &mut [T], key: impl Fn(&T) -> &str) {
    values.sort_by(|left, right| key(left).encode_utf16().cmp(key(right).encode_utf16()));
}

pub(crate) fn manifest_digest(domain: &str, content: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(format!("semctx:{domain}:v1\0"));
    digest.update(content.as_bytes());
    format!("sha256:{:x}", digest.finalize())
}

fn scope(
    repository: &str,
    paths: &[&str],
    source: &Value,
    language: &str,
    dialect: Option<&str>,
) -> Result<Value> {
    let mut scope = json!({
        "repositoryIdentity": repository,
        "sourceStateDigest": digest_canonical(source)?,
        "selectedPathSetDigest": digest_canonical(&json!(paths))?,
        "selectedPaths": paths,
        "language": language,
    });
    if let Some(version) = dialect {
        scope["dialectVersion"] = json!(version)
    }
    Ok(scope)
}

// Resolve membership before hashing profiles, batches and producer results.
// Repository-only scopes and candidates with no graph artifact use scope directly.
struct ArtifactScopes<'a> {
    repository: &'a str,
    units: Option<&'a [Value]>,
    root_package: bool,
}

impl ArtifactScopes<'_> {
    fn for_file(
        &self,
        path: &str,
        source: &Value,
        language: &str,
        dialect: Option<&str>,
    ) -> Result<Value> {
        let mut result = scope(self.repository, &[path], source, language, dialect)?;
        let owner = match self.units {
            Some(nodes) => crate::protocol::workspace::parent(nodes, path)
                .map(|unit| text(unit, "id"))
                .transpose()?,
            None => self.root_package.then_some("workspace:."),
        };
        if let Some(id) = owner {
            result["workspaceUnitId"] = json!(id);
        }
        Ok(result)
    }
}

fn occurrence_facts(
    batch: &Value,
    bound_sources: bool,
) -> Result<(Value, BTreeMap<String, Vec<Value>>)> {
    if batch["schema_version"] != 1
        || batch["profile"] != "ordinary"
        || !(batch["terminal"] == "complete"
            || bound_sources
                && batch["case_id"] == "native-partial-preview"
                && batch["terminal"] == "refused")
        || batch["complete"] != true
    {
        return Err("ordinary complete schema-v1 batch required".into());
    }
    let mut repository_fact = None;
    let mut selected = BTreeMap::<String, Vec<Value>>::new();
    for record in array(batch, "facts")? {
        let kind = text(record, "record")?;
        let payload = &record["payload"];
        let mut fact = payload.as_object().cloned().ok_or("invalid fact payload")?;
        fact.insert("factType".into(), json!(kind));
        fact.insert("ordinal".into(), json!(0));
        let evidence = array(payload, "evidence")?;
        // The graph intentionally merges repeated declarations. Each file's
        // observation must retain its own statement and source location.
        if bound_sources
            && kind == "node"
            && let Some(entries) = batch["index_markers"].get(text(payload, "id")?)
        {
            for entry in entries.as_array().ok_or("invalid shared marker")? {
                let path = text(&entry["evidence"], "filePath")?;
                let mut local = Value::Object(fact.clone());
                local["evidence"] = json!([entry["evidence"]]);
                local["tags"]
                    .as_array_mut()
                    .ok_or("missing marker tags")?
                    .retain(|tag| tag != "statement-divergent");
                local["metadata"] = match entry.get("statement") {
                    Some(value) => json!({"statement":value}),
                    None => json!({}),
                };
                selected.entry(path.into()).or_default().push(local);
            }
            continue;
        }
        let path = payload["filePath"]
            .as_str()
            .or_else(|| evidence.first()?.get("filePath")?.as_str());
        match (kind, text(payload, "kind")?, path) {
            ("node", "repository", None) if evidence.is_empty() => {
                if repository_fact.replace(Value::Object(fact)).is_some() {
                    return Err("duplicate repository fact".into());
                }
            }
            (
                "node",
                "module" | "test" | "function" | "class" | "interface" | "type" | "enum",
                Some(path),
            )
            | (
                "node",
                "capability" | "invariant" | "contract" | "risk" | "bounded_context",
                Some(path),
            ) => {
                if !bound_sources
                    && (payload["tags"] != json!([])
                        || payload.get("boundedContext").is_some()
                        || payload.get("filePath").is_none())
                {
                    return Err("unsupported TypeScript sidecar marker".into());
                }
                if evidence.is_empty()
                    || evidence
                        .iter()
                        .any(|reference| reference["filePath"] != path)
                {
                    return Err("unbound node evidence".into());
                }
                selected
                    .entry(path.into())
                    .or_default()
                    .push(Value::Object(fact));
            }
            (
                "edge",
                semantic_kind @ ("belongs_to"
                | "declares"
                | "imports"
                | "calls"
                | "covers"
                | "tested_by"
                | "implements_capability"
                | "constrained_by"
                | "related_to"),
                Some(path),
            ) => {
                if !bound_sources
                    && matches!(
                        semantic_kind,
                        "implements_capability" | "constrained_by" | "related_to"
                    )
                {
                    return Err("unsupported TypeScript sidecar marker".into());
                }
                fact.remove("id");
                if evidence.is_empty()
                    || evidence
                        .iter()
                        .any(|reference| reference["filePath"] != path)
                {
                    return Err("unbound edge evidence".into());
                }
                let selected = selected.entry(path.into()).or_default();
                if matches!(semantic_kind, "calls" | "covers" | "tested_by") {
                    if payload["metadata"] != json!({}) {
                        return Err("unsupported metadata on occurrence edge".into());
                    }
                    for reference in evidence {
                        let mut occurrence = fact.clone();
                        occurrence.insert("evidence".into(), json!([reference]));
                        selected.push(Value::Object(occurrence));
                    }
                } else {
                    if matches!(semantic_kind, "belongs_to" | "declares") && evidence.len() != 1 {
                        return Err("unsupported structural edge multiplicity".into());
                    }
                    selected.push(Value::Object(fact));
                }
            }
            _ => return Err("unsupported TypeScript sidecar fact".into()),
        }
    }
    Ok((repository_fact.ok_or("missing repository fact")?, selected))
}

fn canonical_facts(facts: Vec<Value>) -> Result<Vec<Value>> {
    let mut records = Vec::new();
    for fact in facts {
        let identity = if fact["factType"] == "node" {
            text(&fact, "id")?.to_owned()
        } else {
            format!(
                "{}:{}:{}",
                text(&fact, "kind")?,
                text(&fact, "from")?,
                text(&fact, "to")?
            )
        };
        records.push((identity, digest_canonical(&fact)?, fact));
    }
    records.sort_by(|a, b| {
        a.0.encode_utf16()
            .cmp(b.0.encode_utf16())
            .then(a.1.cmp(&b.1))
    });
    Ok(records
        .into_iter()
        .enumerate()
        .map(|(ordinal, (_, _, mut fact))| {
            fact["ordinal"] = json!(ordinal);
            fact
        })
        .collect())
}

struct Coordinates {
    producer: Value,
    config: String,
    schema: String,
}

#[derive(Default)]
struct SidecarParts {
    profiles: Vec<Value>,
    batches: Vec<Value>,
    results: Vec<Value>,
    ledger: Vec<Value>,
}

fn append_batch(
    parts: &mut SidecarParts,
    coordinates: &Coordinates,
    scope: Value,
    facts: Vec<Value>,
) -> Result<()> {
    let kinds = facts
        .iter()
        .map(|fact| text(fact, "kind"))
        .collect::<Result<BTreeSet<_>>>()?;
    let mut profiles = Vec::new();
    let repository = scope["language"] == "repository";
    for kind in &kinds {
        let id = if repository {
            format!(
                "repository:{kind}:{}:{}",
                text(&scope, "selectedPathSetDigest")?,
                coordinates.schema
            )
        } else {
            digest_canonical(
                &json!({"factKind": kind, "scope": scope, "producer": coordinates.producer,
                "producerConfigurationDigest": coordinates.config, "factSchemaDigest": coordinates.schema}),
            )?
        };
        parts.profiles.push(json!({"profileId": id, "factKind": kind, "scope": scope, "producer": coordinates.producer,
            "producerConfigurationDigest": coordinates.config, "factSchemaDigest": coordinates.schema,
            "evidenceContract": "source-lines-v1", "resolutionSemantics": if repository || matches!(scope["language"].as_str(),Some("markdown"|"sql")) { "structural-source-v1" } else if scope["language"] == "javascript" { "javascript-static-r0-v1" } else { "typescript-static-r0-v1" },
            "soundnessClaim": "best-effort-static", "completenessClaim": "producer-declared", "negativeEvidenceEligible": false, "label": "structural"}));
        profiles.push(id);
    }
    let source = text(&scope, "sourceStateDigest")?;
    let id = digest_canonical(
        &json!({"scope": scope, "producer": coordinates.producer, "producerConfigurationDigest": coordinates.config,
        "factSchemaDigest": coordinates.schema, "facts": facts}),
    )?;
    let result = digest_canonical(
        &json!({"batchId": id, "sourceDigest": source, "producerConfigurationDigest": coordinates.config, "factSchemaDigest": coordinates.schema}),
    )?;
    parts.batches.push(json!({"schemaVersion": 1, "batchId": id, "scope": scope, "producer": coordinates.producer,
        "producerConfigurationDigest": coordinates.config, "factSchemaDigest": coordinates.schema, "sourceDigest": source,
        "factKinds": kinds, "capabilityProfileIds": profiles, "evidenceContract": "source-lines-v1", "facts": facts}));
    parts.results.push(json!({"resultId": result, "status": "completed", "producer": coordinates.producer, "scope": scope, "factBatchId": id}));
    Ok(())
}

pub(crate) fn build_sidecar(
    capture: &CapturedSources,
    batch: &Value,
    dialect: &str,
    artifact: &str,
) -> Result<(Value, String)> {
    build_bound_sidecar(capture, Some(batch), dialect, artifact, None, None)
}

pub(super) fn structural_repository(capture: &CapturedSources) -> Result<Value> {
    let name = capture
        .root()
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("missing root name")?;
    Ok(
        json!({"id":semctx_sql_index::repository_id(name),"kind":"repository","name":name,
        "tags":[],"metadata":{"root":capture.root()},"evidence":[]}),
    )
}

pub(crate) fn build_bound_sidecar(
    capture: &CapturedSources,
    batch: Option<&Value>,
    dialect: &str,
    artifact: &str,
    discovered: Option<&Value>,
    layout: Option<&Value>,
) -> Result<(Value, String)> {
    if batch.is_some_and(|b| b["producer_artifact_id"] != artifact) {
        return Err("TypeScript producer artifact identity changed".into());
    }
    let coordinates = Coordinates {
        producer: if batch.is_none() {
            json!({"identity":"@semantic-context/structural-index/experimental-native","version":env!("CARGO_PKG_VERSION")})
        } else {
            json!({"identity": "@semantic-context/ts-analyzer/experimental-native-r0", "version": format!("{dialect}/{artifact}")})
        },
        config: digest_canonical(&capture.config)?,
        schema: digest_canonical(
            &json!({"schemaVersion": 1, "facts": ["node", "edge"], "evidence": "source-lines-v1"}),
        )?,
    };
    let (repository_fact, mut selected) = match batch {
        Some(batch) => occurrence_facts(batch, discovered.is_some())?,
        None if capture.multi_language() && capture.roots.is_empty() && discovered.is_some() => {
            let mut repository = structural_repository(capture)?;
            repository["factType"] = json!("node");
            repository["ordinal"] = json!(0);
            (repository, BTreeMap::new())
        }
        None => return Err("missing compiler report".into()),
    };
    let repository = text(&repository_fact, "id")?.to_owned();
    if repository_fact["metadata"]["root"].as_str().map(Path::new) != Some(capture.root()) {
        return Err("TypeScript repository node root differs from captured sources".into());
    }
    let artifacts = ArtifactScopes {
        repository: &repository,
        units: match (capture.multi_language(), layout) {
            (true, Some(layout)) => Some(array(layout, "nodes")?),
            (false, None) => None,
            _ => return Err("workspace layout does not match capture mode".into()),
        },
        root_package: capture.package.is_some(),
    };
    let mut parts = SidecarParts::default();
    append_batch(
        &mut parts,
        &coordinates,
        scope(&repository, &[], &json!([]), "repository", None)?,
        vec![repository_fact],
    )?;
    let mut input = BTreeMap::new();
    for path in &capture.roots {
        let content = capture
            .files
            .get(path)
            .ok_or("missing captured root contents")?;
        let relative = Path::new(path)
            .strip_prefix(capture.root())
            .map_err(|error| error.to_string())?
            .to_str()
            .ok_or("invalid source path")?
            .replace('\\', "/");
        let role = capture.roles.get(&relative).copied().unwrap_or("source");
        let language = match path.rsplit('.').next() {
            Some("js" | "jsx" | "cjs" | "mjs") => "javascript",
            _ => "typescript",
        };
        let source = json!({"relPath": relative, "role": role, "language": (capture.config["version"] == 2).then_some(language), "content": content.replace("\r\n", "\n")});
        let source_scope = artifacts.for_file(&relative, &source, language, Some(dialect))?;
        let facts = selected.remove(&relative).ok_or("missing source facts")?;
        let declaration = capture.multi_language()
            && [".d.ts", ".d.mts", ".d.cts"]
                .iter()
                .any(|s| path.ends_with(s));
        let mut reasons = Vec::new();
        if capture.partial() {
            for issue in array(batch.ok_or("missing compiler report")?, "diagnostics")?
                .iter()
                .filter(|d| d["subject_id"] == relative)
            {
                if reasons.is_empty() {
                    reasons.push(json!("PRODUCER_FAILED"));
                }
                reasons.push(issue["code"].clone());
            }
        }
        let mut node_next = false;
        if capture.mixed()
            && let Some(limits) =
                batch.ok_or("missing compiler report")?["configurationLimits"].get(&relative)
        {
            node_next = limits["nodeNextEdgesMatched"] == true;
            reasons.push(if node_next {
                json!("NODE_NEXT_STRUCTURAL_EDGES_MATCHED")
            } else {
                json!("PRODUCER_FAILED")
            });
            reasons.extend(array(limits, "reasons")?.iter().cloned());
        }
        let failed = !node_next && !reasons.is_empty();
        let recovered = capture.partial()
            && failed
            && language == "typescript"
            && !declaration
            && reasons.iter().skip(1).all(|r| {
                r.as_str()
                    .is_some_and(|code| code.starts_with("SOURCE_PARSE_ERROR:"))
            });
        if recovered
            && facts.iter().any(|f| {
                if f["kind"] == "imports" {
                    return !(f["from"] == format!("mod:{relative}")
                        || f["from"] == format!("test:{relative}"))
                        || !f["to"]
                            .as_str()
                            .is_some_and(|id| id.starts_with("mod:") || id.starts_with("test:"));
                }
                !matches!(
                    f["kind"].as_str(),
                    Some(
                        "module"
                            | "test"
                            | "belongs_to"
                            | "declares"
                            | "function"
                            | "class"
                            | "interface"
                            | "type"
                            | "enum"
                    )
                )
            })
        {
            return Err("unexpected relationship in recovered navigation source".into());
        }
        if (declaration || failed && !recovered)
            && (facts.len() != 2
                || !facts
                    .iter()
                    .any(|f| f["kind"] == "module" || f["kind"] == "test")
                || !facts.iter().any(|f| f["kind"] == "belongs_to"))
        {
            return Err("unexpected fact for a file-only source".into());
        }
        if declaration && capture.mixed() {
            // The pinned compiler has checked syntax and bound the file bytes.
            // Keep its file node in the graph, but only navigation may publish
            // declaration outlines or claim a completed analysis for this scope.
            parts.ledger.push(json!({
                "candidateIdentity": format!("{language}:{relative}"), "scope": source_scope,
                "selectionDecision": "selected", "analysisOutcome": "unsupported",
                "selectionReasons": [], "analysisReasons": ["SOURCE_DECLARATION_FILE_UNSUPPORTED"]
            }));
            input.insert(relative, source);
            continue;
        }
        // A failed subject is still part of the bound input. Its diagnostic
        // belongs in the ledger, never in a completed producer result.
        let offset = parts.profiles.len();
        if !failed {
            append_batch(
                &mut parts,
                &coordinates,
                source_scope.clone(),
                canonical_facts(facts)?,
            )?;
        }
        let partial =
            declaration || node_next || capture.multi_language() && language == "javascript";
        if !failed && partial {
            for profile in &mut parts.profiles[offset..] {
                profile["completenessClaim"] = json!("partial");
                if declaration {
                    profile["resolutionSemantics"] = json!("typescript-declaration-outline-v1");
                } else if node_next {
                    profile["resolutionSemantics"] = json!("node-next-structural-replay-v1");
                }
            }
        }
        if !failed && declaration {
            reasons.push(json!("DECLARATION_STRUCTURE_ONLY"));
        } else if !failed && capture.multi_language() && language == "javascript" {
            reasons.push(json!("JAVASCRIPT_PARTIAL_STATIC_ONLY"));
            if capture.mixed() {
                let limits = batch.ok_or("missing mixed compiler report")?["javascriptLimits"]
                    [&relative]
                    .as_array()
                    .ok_or("missing JavaScript limitation inventory")?;
                if !limits.iter().all(Value::is_string) {
                    return Err("invalid JavaScript limitations".into());
                }
                reasons.extend(limits.iter().cloned());
            }
        }
        parts.ledger.push(json!({"candidateIdentity": format!("{language}:{relative}"), "scope": source_scope,
            "selectionDecision": "selected", "analysisOutcome": if failed {"failed"}else{"analyzed"}, "selectionReasons": [], "analysisReasons": reasons,
            "selectedProducer": coordinates.producer}));
        input.insert(relative, source);
    }
    if !selected.is_empty() {
        return Err("facts outside captured sources".into());
    }
    if let Some(discovery) = discovered {
        if capture.multi_language() {
            #[cfg(feature = "partial-index")]
            partial::append(
                &mut parts,
                &mut input,
                &artifacts,
                &coordinates,
                discovery,
                capture,
            )?;
            #[cfg(not(feature = "partial-index"))]
            return Err("partial indexing is unavailable in this build".into());
        }
        for file in array(discovery, "files")?
            .iter()
            .filter(|f| matches!(f["role"].as_str(), Some("document" | "migration")))
        {
            let path = text(file, "relPath")?;
            let content = text(file, "content")?;
            let (language, facts) = if file["role"] == "migration" {
                let leaf = capture
                    .root()
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or("missing repository name")?;
                (
                    "sql",
                    semctx_sql_index::migration_facts(leaf, path, content)?,
                )
            } else {
                (
                    "markdown",
                    semctx_markdown_index::document_facts(path, content, &repository, 0),
                )
            };
            let producer = Coordinates {
                producer: json!({"identity":format!("@semantic-context/{language}-index/experimental-native"),"version":env!("CARGO_PKG_VERSION")}),
                config: coordinates.config.clone(),
                schema: coordinates.schema.clone(),
            };
            let source = json!({"relPath":path,"role":file["role"],"language":(capture.config["version"]==2).then_some(language),"content":content.replace("\r\n","\n")});
            let document_scope = artifacts.for_file(path, &source, language, None)?;
            append_batch(
                &mut parts,
                &producer,
                document_scope.clone(),
                canonical_facts(facts)?,
            )?;
            parts.ledger.push(json!({"candidateIdentity":format!("{language}:{path}"),"scope":document_scope,
                "selectionDecision":"selected","analysisOutcome":"analyzed","selectionReasons":[],"analysisReasons":[],
                "selectedProducer":producer.producer}));
            if input.insert(path.to_owned(), source).is_some() {
                return Err("duplicate native document".into());
            }
        }
    }
    let excluded: Vec<Value> = match discovered {
        Some(discovery) => array(discovery,"candidates")?.iter().filter(|row|row["selectionDecision"]=="excluded").cloned().collect(),
        None => capture.excluded.iter().map(|(relative, language)| json!({"relPath": relative, "language": language, "selectionDecision": "excluded", "analysisOutcome": "not_applicable", "reason": "LEGACY_UNSUPPORTED_EXTENSION"})).collect(),
    };
    for candidate in excluded {
        let relative = text(&candidate, "relPath")?;
        let language = text(&candidate, "language")?;
        let reason = text(&candidate, "reason")?;
        let version = match language {
            "javascript" => Some(dialect),
            "python" => Some("<=3.12"),
            _ => None,
        };
        let excluded_scope = scope(&repository, &[relative], &candidate, language, version)?;
        parts.ledger.push(json!({"candidateIdentity": format!("{language}:{relative}"), "scope": excluded_scope,
            "selectionDecision": "excluded", "analysisOutcome": "not_applicable", "selectionReasons": [reason], "analysisReasons": [reason]}));
    }
    let mut paths: Vec<_> = input.keys().map(String::as_str).collect();
    utf16_sort(&mut paths, |path| path);
    let files = json!(paths.iter().map(|path| &input[*path]).collect::<Vec<_>>());
    let manifest_files = paths.iter().map(|path| {
        let source = &input[*path];
        Ok(json!({"path": path, "role": source["role"], "contentHash": manifest_digest("analysis-input-content", text(source, "content")?)}))
    }).collect::<Result<Vec<_>>>()?;
    let analysis_input_hash = manifest_digest(
        "analysis-input-manifest",
        &canonical_json(&json!({"config": capture.config, "files": manifest_files}))?,
    );
    // A selected but disabled source contributes its path and the exact
    // discovery outcome, never source text, a producer, or a fact batch.
    if capture.multi_language()
        && let Some(discovery) = discovered
    {
        for candidate in array(discovery, "candidates")?
            .iter()
            .filter(|row| row["analysisOutcome"] == "disabled")
        {
            let path = text(candidate, "relPath")?;
            let language = crate::protocol::disabled_language(&capture.config, path)
                .ok_or("unconfigured disabled source")?;
            crate::protocol::validate_disabled(candidate, language)?;
            if input.contains_key(path) {
                return Err("disabled source supplied facts".into());
            }
            paths.push(path);
            let version = match language {
                "typescript" | "javascript" => Some(dialect),
                "python" => Some("<=3.12"),
                _ => None,
            };
            let disabled_scope = scope(&repository, &[path], candidate, language, version)?;
            parts.ledger.push(
                json!({"candidateIdentity":format!("{language}:{path}"),"scope":disabled_scope,
                "selectionDecision":"selected","analysisOutcome":"disabled",
                "selectionReasons":["LANGUAGE_DISABLED"],"analysisReasons":["LANGUAGE_DISABLED"]}),
            );
        }
        utf16_sort(&mut paths, |path| path);
    }
    let repository_scope = scope(&repository, &paths, &files, "repository", None)?;
    utf16_sort(&mut parts.profiles, |row| {
        row["profileId"].as_str().unwrap_or_default()
    });
    utf16_sort(&mut parts.batches, |row| {
        row["batchId"].as_str().unwrap_or_default()
    });
    utf16_sort(&mut parts.results, |row| {
        row["resultId"].as_str().unwrap_or_default()
    });
    utf16_sort(&mut parts.ledger, |row| {
        row["candidateIdentity"].as_str().unwrap_or_default()
    });
    Ok((
        json!({"schemaVersion": 1, "scope": repository_scope, "producerConfigurationDigest": coordinates.config,
        "factSchemaDigest": coordinates.schema, "sourceDigest": text(&repository_scope, "sourceStateDigest")?,
        "capabilityProfiles": parts.profiles, "discoveryLedger": parts.ledger, "producerResults": parts.results, "factBatches": parts.batches}),
        analysis_input_hash,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "partial-index")]
    fn assert_not_produced(result: &Value, path: &str) -> Result<()> {
        for field in ["capabilityProfiles", "factBatches", "producerResults"] {
            for item in array(result, field)? {
                assert!(
                    !array(&item["scope"], "selectedPaths")?
                        .iter()
                        .any(|p| p == path)
                );
            }
        }
        Ok(())
    }

    #[cfg(feature = "partial-index")]
    #[test]
    fn disabled_candidates_bind_paths_without_producers_or_fact_batches() -> Result<()> {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::acquire::normal_root(temp.path().canonicalize().unwrap())?;
        let config = json!({"repositoryRoot":root,"version":2,"selectionMode":"globs-v1",
            "languages":{"typescript":"off","javascript":"off","python":"off","rust":"off","sql":"off","markdown":"on"}});
        std::fs::write(root.join("readme.md"), "# Example\n").unwrap();
        let mut discovery = json!({"candidates":[
            {"relPath":"readme.md","language":"markdown","selectionDecision":"selected","reason":"SELECTED"}],
            "files":[{"relPath":"readme.md","language":"markdown","role":"document","content":"# Example\n"}],
            "dependencies":[]});
        let disabled = [
            ("old.ts", "typescript"),
            ("old.js", "javascript"),
            ("old.py", "python"),
            ("old.rs", "rust"),
            ("old.sql", "sql"),
        ];
        for (path, language) in disabled {
            std::fs::write(root.join(path), [0xff]).unwrap();
            discovery["candidates"].as_array_mut().unwrap().push(
                json!({"relPath":path,"language":language,"selectionDecision":"selected","reason":"LANGUAGE_DISABLED","analysisOutcome":"disabled"}));
        }
        for partial in [true, false] {
            let capture = crate::acquire::retain_mixed(&root, &config, &discovery, true, partial)?;
            let build = |d: &Value| {
                build_bound_sidecar(
                    &capture,
                    None,
                    "5.9.3",
                    "empty",
                    Some(d),
                    Some(&json!({"nodes":[]})),
                )
            };
            let result = build(&discovery)?.0;
            assert_eq!(
                array(&result["scope"], "selectedPaths")?.len(),
                disabled.len() + 1
            );
            for (path, language) in disabled {
                let id = format!("{language}:{path}");
                let matching = array(&result, "discoveryLedger")?
                    .iter()
                    .filter(|e| e["candidateIdentity"] == id)
                    .collect::<Vec<_>>();
                assert_eq!(matching.len(), 1);
                let row = matching[0];
                assert_eq!(row["scope"]["language"], language);
                assert_eq!(row["scope"]["selectedPaths"], json!([path]));
                assert_eq!(row["selectionDecision"], "selected");
                assert_eq!(row["analysisOutcome"], "disabled");
                assert_eq!(row["analysisReasons"], json!(["LANGUAGE_DISABLED"]));
                assert_eq!(row["selectionReasons"], json!(["LANGUAGE_DISABLED"]));
                assert!(row.get("selectedProducer").is_none());
                assert_not_produced(&result, path)?;
            }
            let mut forged = discovery.clone();
            forged["candidates"][1]["language"] = json!("javascript");
            assert!(build(&forged).is_err());
        }
        Ok(())
    }

    #[test]
    fn workspace_scope_follows_containment_and_changes_all_bound_identities() -> Result<()> {
        let units = [
            json!({"root":"packages/a","id":"workspace:packages/a"}),
            json!({"root":"packages/a/lib","id":"workspace:packages/a/lib"}),
        ];
        let files = ArtifactScopes {
            repository: "repo:example",
            units: Some(&units),
            root_package: false,
        };
        let path = "packages/a/lib/main.ts";
        let file = json!({"relPath":path});
        let selected = files.for_file(path, &file, "typescript", None)?;
        assert_eq!(selected["workspaceUnitId"], "workspace:packages/a/lib");
        assert_eq!(
            files.for_file("packages/a/lib2/doc.md", &file, "markdown", None)?["workspaceUnitId"],
            "workspace:packages/a"
        );
        assert!(
            files
                .for_file("packages/ab/data.sql", &file, "sql", None)?
                .get("workspaceUnitId")
                .is_none()
        );
        let root = ArtifactScopes {
            units: None,
            root_package: true,
            ..files
        };
        let original = root.for_file(path, &file, "typescript", None)?;
        assert_eq!(original["workspaceUnitId"], "workspace:.");
        let coords = Coordinates {
            producer: json!({"identity":"example","version":"1"}),
            config: "config".into(),
            schema: "schema".into(),
        };
        let mut parts = SidecarParts::default();
        for current in [&selected, &original] {
            append_batch(
                &mut parts,
                &coords,
                current.clone(),
                vec![json!({"kind":"module"})],
            )?;
        }
        for (rows, key) in [
            (&parts.profiles, "profileId"),
            (&parts.batches, "batchId"),
            (&parts.results, "resultId"),
        ] {
            assert_eq!(rows[0]["scope"], selected);
            assert_eq!(rows[1]["scope"], original);
            assert_ne!(rows[0][key], rows[1][key]);
        }
        Ok(())
    }

    fn captured_batch() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/aliased-reexport.stdin"))
            .expect("captured TypeScript batch")
    }

    fn raw_edge<'a>(batch: &'a mut Value, kind: &str) -> &'a mut Value {
        batch["facts"]
            .as_array_mut()
            .expect("raw facts")
            .iter_mut()
            .find(|row| row["record"] == "edge" && row["payload"]["kind"] == kind)
            .map(|row| &mut row["payload"])
            .expect("edge payload")
    }

    #[test]
    fn preserves_call_occurrences_and_aggregated_import_evidence() {
        let mut batch = captured_batch();
        for kind in ["calls", "imports"] {
            let evidence = raw_edge(&mut batch, kind)["evidence"]
                .as_array_mut()
                .expect("evidence list");
            evidence.push(evidence[0].clone());
        }
        let (_, mut per_path) = occurrence_facts(&batch, false).expect("ordinary occurrences");
        let facts = canonical_facts(per_path.remove("src/main.ts").expect("main facts"))
            .expect("ordered facts");
        let calls: Vec<_> = facts.iter().filter(|row| row["kind"] == "calls").collect();
        let imports: Vec<_> = facts
            .iter()
            .filter(|row| row["kind"] == "imports")
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["evidence"], calls[1]["evidence"]);
        assert_ne!(calls[0]["ordinal"], calls[1]["ordinal"]);
        assert_eq!(imports.len(), 1);
        assert_eq!(
            imports[0]["evidence"]
                .as_array()
                .expect("evidence list")
                .len(),
            2
        );
    }

    #[test]
    fn refuses_edges_without_reconstructible_occurrences() {
        let mut batch = captured_batch();
        raw_edge(&mut batch, "calls")["metadata"] = json!({"origin": "unmodeled"});
        assert_eq!(
            occurrence_facts(&batch, false).expect_err("unmodeled occurrence metadata"),
            "unsupported metadata on occurrence edge"
        );
        let mut batch = captured_batch();
        let evidence = raw_edge(&mut batch, "declares")["evidence"]
            .as_array_mut()
            .expect("evidence list");
        evidence.push(evidence[0].clone());
        assert_eq!(
            occurrence_facts(&batch, false).expect_err("unmodeled declaration multiplicity"),
            "unsupported structural edge multiplicity"
        );
    }

    #[test]
    fn refuses_markers_carried_only_by_the_assembled_node() {
        let mut batch = captured_batch();
        let symbol = batch["facts"]
            .as_array_mut()
            .expect("facts")
            .iter_mut()
            .find(|row| row["payload"]["kind"] == "function")
            .expect("function node");
        symbol["payload"]["tags"] = json!(["critical"]);
        assert_eq!(
            occurrence_facts(&batch, false).expect_err("author tag is outside scope"),
            "unsupported TypeScript sidecar marker"
        );
    }
}
