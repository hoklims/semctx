use crate::facts::{IndexedLanguage, document_metadata};
use crate::identity::slugify;
use semctx_canonical::digest_canonical;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Capture {
    pub(crate) config: Value,
    producer: Value,
    dialect_version: String,
    paths: Vec<String>,
    facts: Vec<Value>,
    #[serde(default)]
    markdown_relations: bool,
    #[serde(default)]
    workspace_markdown: bool,
    pub(crate) files: Vec<SourceInput>,
    candidates: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceInput {
    pub(crate) rel_path: String,
    pub(crate) role: String,
    language: Option<String>,
    pub(crate) content: String,
}

#[derive(Clone)]
struct Identities {
    root: String,
    repository: String,
    producer: Value,
    configuration_digest: String,
    schema_digest: String,
}

#[derive(Default)]
struct Batches {
    profiles: Vec<Value>,
    facts: Vec<Value>,
    results: Vec<Value>,
    ledger: Vec<Value>,
}

pub(crate) type Failure = Box<dyn std::error::Error>;

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Failure> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing text field: {key}").into())
}

fn canonical_relative_path(path: &str) -> bool {
    !path.contains('\\') && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn selected_language(path: &str) -> Option<IndexedLanguage> {
    IndexedLanguage::for_path(path).filter(|_| canonical_relative_path(path))
}

pub(crate) fn compare_text(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn scope(
    ids: &Identities,
    language: &str,
    paths: &[&str],
    source_digest: &str,
    workspace_member: bool,
) -> Result<Value, Failure> {
    let mut scope = json!({
        "repositoryIdentity": ids.repository, "sourceStateDigest": source_digest,
        "selectedPathSetDigest": digest_canonical(&json!(paths))?, "selectedPaths": paths,
    });
    if workspace_member {
        scope["workspaceUnitId"] = json!("workspace:.");
    }
    scope["language"] = json!(language);
    Ok(scope)
}

fn wire_markdown_fact(fact: &Value, evidence: Vec<Value>) -> Result<Value, Failure> {
    let kind = text(fact, "kind")?;
    let mut wire = json!({"factType":fact["factType"],"ordinal":0});
    let object = wire.as_object_mut().expect("fact wire object");
    match text(fact, "factType")? {
        "node" => {
            for field in ["id", "kind", "name", "filePath", "boundedContext"] {
                if let Some(value) = fact.get(field) {
                    object.insert(field.to_owned(), value.clone());
                }
            }
            object.insert("evidence".to_owned(), json!(evidence));
            let fields = if kind == "decision" {
                ["metadata", "tags"]
            } else {
                ["tags", "metadata"]
            };
            for field in fields {
                object.insert(field.to_owned(), fact[field].clone());
            }
        }
        "edge" => {
            for field in ["kind", "from", "to"] {
                object.insert(field.to_owned(), fact[field].clone());
            }
            object.insert("evidence".to_owned(), json!(evidence));
            object.insert("metadata".to_owned(), fact["metadata"].clone());
            if let Some(provenance) = fact.get("provenance") {
                object.insert("provenance".to_owned(), provenance.clone());
            }
        }
        _ => return Err("unsupported Markdown fact wire type".into()),
    }
    Ok(wire)
}

fn wire_fact(fact: Value, markdown_relations: bool) -> Result<Value, Failure> {
    let source = fact["evidence"].as_array().ok_or("missing evidence")?;
    let evidence: Vec<_> = source
        .iter()
        .map(|reference| {
            json!({
                "filePath": reference["filePath"], "startLine": reference["startLine"],
                "sourceKind": reference["sourceKind"]
            })
        })
        .collect();
    if markdown_relations {
        return wire_markdown_fact(&fact, evidence);
    }
    match (text(&fact, "factType")?, text(&fact, "kind")?) {
        ("node", "migration") => Ok(json!({
            "factType": "node", "ordinal": 0, "id": fact["id"], "kind": "migration", "name": fact["name"],
            "filePath": fact["filePath"], "evidence": evidence, "metadata": fact["metadata"], "tags": fact["tags"]
        })),
        ("node", "document") => {
            let metadata = fact["metadata"]
                .as_object()
                .and_then(document_metadata)
                .ok_or("unsupported document metadata")?;
            Ok(json!({
                "factType": "node", "ordinal": 0, "id": fact["id"], "kind": "document", "name": fact["name"],
                "filePath": fact["filePath"], "evidence": evidence, "tags": fact["tags"], "metadata": metadata
            }))
        }
        ("node", "invariant") => Ok(json!({
            "factType": "node", "ordinal": 0, "id": fact["id"], "kind": "invariant", "name": fact["name"],
            "evidence": evidence, "tags": fact["tags"], "metadata": fact["metadata"]
        })),
        ("edge", _) => Ok(json!({
            "factType": "edge", "ordinal": 0, "kind": fact["kind"], "from": fact["from"], "to": fact["to"],
            "evidence": evidence, "metadata": fact["metadata"]
        })),
        _ => Err("unsupported SQL fact wire type".into()),
    }
}

fn canonical_facts(facts: Vec<Value>, markdown_relations: bool) -> Result<Vec<Value>, Failure> {
    let mut keys = Vec::with_capacity(facts.len());
    for fact in facts {
        let fact = wire_fact(fact, markdown_relations)?;
        let identity = match text(&fact, "factType")? {
            "node" => text(&fact, "id")?.to_owned(),
            "edge" => format!(
                "{}:{}:{}",
                text(&fact, "kind")?,
                text(&fact, "from")?,
                text(&fact, "to")?
            ),
            _ => return Err("unsupported SQL fact".into()),
        };
        let hash = digest_canonical(&fact)?;
        keys.push((identity, hash, fact));
    }
    keys.sort_by(|left, right| compare_text(&left.0, &right.0).then(left.1.cmp(&right.1)));
    Ok(keys
        .into_iter()
        .enumerate()
        .map(|(ordinal, (_, _, mut fact))| {
            fact["ordinal"] = json!(ordinal);
            fact
        })
        .collect())
}

fn add_batch(
    batches: &mut Batches,
    ids: &Identities,
    scope: Value,
    facts: Vec<Value>,
) -> Result<(), Failure> {
    let fact_kinds: BTreeSet<&str> = facts
        .iter()
        .map(|fact| text(fact, "kind"))
        .collect::<Result<_, _>>()?;
    let mut profile_ids = Vec::with_capacity(fact_kinds.len());
    for &kind in &fact_kinds {
        let profile_id = if kind == "repository" {
            format!(
                "repository:repository:{}:{}",
                scope["selectedPathSetDigest"]
                    .as_str()
                    .ok_or("missing selected-path digest")?,
                ids.schema_digest
            )
        } else {
            digest_canonical(&json!({
                "factKind": kind, "scope": scope, "producer": ids.producer,
                "producerConfigurationDigest": ids.configuration_digest, "factSchemaDigest": ids.schema_digest
            }))?
        };
        batches.profiles.push(json!({
            "profileId": profile_id, "factKind": kind, "scope": scope, "producer": ids.producer,
            "producerConfigurationDigest": ids.configuration_digest, "factSchemaDigest": ids.schema_digest,
            "evidenceContract": "source-lines-v1", "resolutionSemantics": "structural-source-v1",
            "soundnessClaim": "best-effort-static", "completenessClaim": "producer-declared",
            "negativeEvidenceEligible": false, "label": "structural"
        }));
        profile_ids.push(profile_id);
    }

    let batch_id = digest_canonical(&json!({
        "scope": scope, "producer": ids.producer, "producerConfigurationDigest": ids.configuration_digest,
        "factSchemaDigest": ids.schema_digest, "facts": facts
    }))?;
    let source_digest = text(&scope, "sourceStateDigest")?;
    let result_id = digest_canonical(&json!({
        "batchId": batch_id, "sourceDigest": source_digest,
        "producerConfigurationDigest": ids.configuration_digest, "factSchemaDigest": ids.schema_digest
    }))?;
    batches.facts.push(json!({
        "schemaVersion": 1, "batchId": batch_id, "scope": scope, "producer": ids.producer,
        "producerConfigurationDigest": ids.configuration_digest, "factSchemaDigest": ids.schema_digest,
        "sourceDigest": source_digest, "factKinds": fact_kinds, "capabilityProfileIds": profile_ids,
        "evidenceContract": "source-lines-v1", "facts": facts
    }));
    batches.results.push(json!({
        "resultId": result_id, "status": "completed", "producer": ids.producer,
        "scope": scope, "factBatchId": batch_id
    }));
    Ok(())
}

fn sort_by_field(values: &mut [Value], key: &str) {
    values.sort_by(|left, right| {
        compare_text(
            left[key].as_str().expect("assigned canonical order field"),
            right[key].as_str().expect("assigned canonical order field"),
        )
    });
}

pub(crate) fn build(capture: Capture) -> Result<Value, Failure> {
    let root = text(&capture.config, "repositoryRoot")?.to_owned();
    let name = Path::new(&root)
        .file_name()
        .and_then(|part| part.to_str())
        .ok_or("invalid repository root")?;
    let v2 = capture.config["version"] == 2;
    if !(capture.config["version"] == 1 || v2)
        || text(&capture.producer, "identity")? != "@semantic-context/ts-analyzer"
        || text(&capture.producer, "version")?.is_empty()
        || capture.dialect_version.is_empty()
    {
        return Err("outside bounded legacy SQL capture".into());
    }
    let legacy_schema =
        json!({"schemaVersion":1,"facts":["node","edge"],"evidence":"source-lines-v1"});
    let ids = Identities {
        root: root.clone(),
        repository: format!("repo:{}", slugify(name)),
        producer: capture.producer,
        configuration_digest: digest_canonical(&capture.config)?,
        schema_digest: digest_canonical(&if v2 {
            json!({ "schemaVersion": 1, "facts": ["node", "edge"], "evidence": "source-lines-v1",
                    "languages": ["typescript", "python", "rust", "markdown", "sql"] })
        } else {
            legacy_schema.clone()
        })?,
    };
    let mut sources = BTreeMap::new();
    for file in capture.files {
        if selected_language(&file.rel_path).is_none_or(|language| {
            file.role != language.file_role()
                || file.language.as_deref() != v2.then_some(language.name())
        }) {
            return Err("unsupported source input".into());
        }
        let source = json!({
            "relPath": file.rel_path, "role": file.role, "language": file.language,
            "content": file.content.replace("\r\n", "\n")
        });
        if sources.insert(file.rel_path, source).is_some() {
            return Err("duplicate source input".into());
        }
    }
    let mut paths: Vec<_> = sources.keys().map(String::as_str).collect();
    paths.sort_by(|left, right| compare_text(left, right));
    if paths != capture.paths {
        return Err("source input paths disagree with facts".into());
    }
    let source_inputs: Vec<_> = paths.iter().map(|path| &sources[*path]).collect();
    let source_digest = digest_canonical(&json!(source_inputs))?;
    let output_scope = scope(&ids, "repository", &paths, &source_digest, false)?;
    let empty_source_digest = digest_canonical(&json!([]))?;
    let repository_scope = scope(&ids, "repository", &[], &empty_source_digest, false)?;
    let mut batches = Batches::default();
    let repository_ids = Identities {
        schema_digest: digest_canonical(&legacy_schema)?,
        ..ids.clone()
    };
    add_batch(
        &mut batches,
        &repository_ids,
        repository_scope,
        vec![json!({
            "factType": "node", "ordinal": 0, "id": ids.repository, "kind": "repository",
            "name": name, "metadata": { "root": ids.root }, "evidence": [], "tags": []
        })],
    )?;

    let mut by_path: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (index, fact) in capture.facts.into_iter().enumerate() {
        let evidence = fact["evidence"].as_array().ok_or("missing fact evidence")?;
        let path = fact["filePath"]
            .as_str()
            .or_else(|| {
                evidence
                    .first()
                    .and_then(|source| source["filePath"].as_str())
            })
            .ok_or("missing fact source")?;
        let language = selected_language(path).ok_or("unsupported fact source language")?;
        let valid_kind = matches!(
            (language, text(&fact, "factType")?, text(&fact, "kind")?),
            (IndexedLanguage::Sql, "node", "migration" | "invariant")
                | (IndexedLanguage::Sql, "edge", "belongs_to" | "related_to")
                | (IndexedLanguage::Markdown, "node", "document")
                | (IndexedLanguage::Markdown, "edge", "belongs_to")
        );
        let authored_document_fact = capture.markdown_relations
            && language == IndexedLanguage::Markdown
            && matches!(
                (text(&fact, "factType")?, text(&fact, "kind")?),
                (
                    "node",
                    "capability" | "invariant" | "decision" | "bounded_context"
                ) | ("edge", "documents" | "decides" | "contradicts")
            );
        let aligned_evidence = !evidence.is_empty()
            && evidence.iter().all(|source| {
                source["filePath"] == path
                    && source["sourceKind"] == language.evidence_kind()
                    && source["startLine"]
                        .as_u64()
                        .is_some_and(|line| match language {
                            IndexedLanguage::Sql => line > 0,
                            IndexedLanguage::Markdown => line == 1,
                        })
            });
        if !(valid_kind || authored_document_fact)
            || !aligned_evidence
            || fact["ordinal"].as_u64() != Some((index + 1) as u64)
            || !sources.contains_key(path)
        {
            return Err("fact does not belong to selected capture".into());
        }
        by_path.entry(path.to_owned()).or_default().push(fact);
    }

    let mut seen_candidates = BTreeSet::new();
    for candidate in capture.candidates {
        let path = text(&candidate, "relPath")?;
        let language = text(&candidate, "language")?;
        if !canonical_relative_path(path) || !seen_candidates.insert(path.to_owned()) {
            return Err("invalid or duplicate discovery candidate".into());
        }
        let candidate_identity = format!("{language}:{path}");
        let decision = text(&candidate, "selectionDecision")?;
        let reason = text(&candidate, "reason")?;
        match (language, decision, reason) {
            ("sql" | "markdown", "selected", "SELECTED")
                if candidate.get("analysisOutcome").is_none()
                    && selected_language(path)
                        .is_some_and(|selected| language == selected.name()) =>
            {
                let source = sources
                    .get(path)
                    .ok_or("selected candidate has no source")?;
                let facts = by_path
                    .remove(path)
                    .ok_or("selected candidate has no facts")?;
                let candidate_scope = scope(
                    &ids,
                    language,
                    &[path],
                    &digest_canonical(source)?,
                    v2 && capture.workspace_markdown && language == "markdown",
                )?;
                add_batch(
                    &mut batches,
                    &ids,
                    candidate_scope.clone(),
                    canonical_facts(facts, capture.markdown_relations && language == "markdown")?,
                )?;
                batches.ledger.push(json!({
                    "candidateIdentity": candidate_identity, "scope": candidate_scope,
                    "selectionDecision": "selected", "analysisOutcome": "analyzed", "selectionReasons": [],
                    "analysisReasons": [], "selectedProducer": ids.producer
                }));
            }
            (
                "unknown" | "javascript" | "python" | "rust",
                "excluded",
                "LEGACY_UNSUPPORTED_EXTENSION",
            ) if candidate["analysisOutcome"] == "not_applicable"
                && !sources.contains_key(path) =>
            {
                let mut candidate_scope = scope(
                    &ids,
                    language,
                    &[path],
                    &digest_canonical(&candidate)?,
                    false,
                )?;
                match language {
                    "javascript" => {
                        candidate_scope["dialectVersion"] = json!(capture.dialect_version)
                    }
                    "python" => candidate_scope["dialectVersion"] = json!("<=3.12"),
                    _ => {}
                }
                batches.ledger.push(json!({
                    "candidateIdentity": candidate_identity, "scope": candidate_scope,
                    "selectionDecision": "excluded", "analysisOutcome": "not_applicable",
                    "selectionReasons": [reason], "analysisReasons": [reason]
                }));
            }
            ("markdown" | "unknown", "excluded", "INCLUDE_MISS" | "EXCLUDE_MATCH")
                if v2
                    && (language == "markdown"
                        || cfg!(all(unix, feature = "extended-clean-v2-discovery")))
                    && candidate["analysisOutcome"] == "not_applicable"
                    && !sources.contains_key(path) =>
            {
                let candidate_scope = scope(
                    &ids,
                    language,
                    &[path],
                    &digest_canonical(&candidate)?,
                    false,
                )?;
                batches.ledger.push(json!({
                    "candidateIdentity": candidate_identity, "scope": candidate_scope,
                    "selectionDecision": "excluded", "analysisOutcome": "not_applicable",
                    "selectionReasons": [reason], "analysisReasons": [reason]
                }));
            }
            _ => return Err("unsupported discovery candidate".into()),
        }
    }
    if !by_path.is_empty() || paths.iter().any(|path| !seen_candidates.contains(*path)) {
        return Err("discovery is missing selected facts".into());
    }
    sort_by_field(&mut batches.profiles, "profileId");
    sort_by_field(&mut batches.ledger, "candidateIdentity");
    sort_by_field(&mut batches.results, "resultId");
    sort_by_field(&mut batches.facts, "batchId");

    Ok(json!({
        "schemaVersion": 1, "scope": output_scope, "producerConfigurationDigest": ids.configuration_digest,
        "factSchemaDigest": ids.schema_digest, "sourceDigest": source_digest,
        "capabilityProfiles": batches.profiles, "discoveryLedger": batches.ledger,
        "producerResults": batches.results, "factBatches": batches.facts
    }))
}
