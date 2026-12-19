use super::{Failure, frame, is_test_target, selected};
use semctx_canonical::{canonical_json, digest_canonical};
use semctx_index_publication::{
    PublicationInput, observe_clean_status, prepare_plane_a, prepare_publication,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], Failure> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing {key}").into())
}

fn fingerprint(domain: &str, text: &str) -> String {
    let mut sha = Sha256::new();
    sha.update(format!("semctx:{domain}:v1\0"));
    sha.update(text);
    format!("sha256:{:x}", sha.finalize())
}

fn proof(root: &Path, args: &[&str]) -> Result<Vec<u8>, Failure> {
    let output = semctx_git_observation::git_object_output(root, args, 1024 * 1024)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err("Git refused retained fixture observation".into());
    }
    Ok(output.stdout)
}

fn scope(
    repository: &str,
    paths: &[&str],
    source: &Value,
    language: &str,
    workspace: bool,
    edition: Option<&Value>,
) -> Result<Value, Failure> {
    let mut scope = json!({"repositoryIdentity":repository,"sourceStateDigest":digest_canonical(source)?,
        "selectedPathSetDigest":digest_canonical(&json!(paths))?,"selectedPaths":paths});
    if workspace {
        scope["workspaceUnitId"] = json!("workspace:.");
    }
    scope["language"] = json!(language);
    if let Some(edition) = edition {
        scope["dialectVersion"] = edition.clone();
    }
    Ok(scope)
}

fn wire_fact(fact: &Value) -> Result<Value, Failure> {
    let kind = frame(fact, "kind")?;
    let mut wire = json!({"factType":fact["factType"],"ordinal":fact["ordinal"]});
    let object = wire.as_object_mut().ok_or("invalid fact envelope")?;
    let selection: &[&str] = if fact["factType"] == "edge" {
        &["kind", "from", "to", "evidence", "metadata", "provenance"]
    } else if kind == "repository" {
        &["id", "kind", "name", "metadata", "evidence", "tags"]
    } else if kind == "decision"
        || fact["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("mod:") || id.starts_with("test:"))
    {
        &[
            "id",
            "kind",
            "name",
            "filePath",
            "boundedContext",
            "exported",
            "evidence",
            "metadata",
            "tags",
        ]
    } else {
        &[
            "id",
            "kind",
            "name",
            "filePath",
            "boundedContext",
            "exported",
            "evidence",
            "tags",
            "metadata",
        ]
    };
    for key in selection {
        if let Some(value) = fact.get(key) {
            object.insert((*key).to_owned(), value.clone());
        }
    }
    Ok(wire)
}

#[derive(Default)]
struct Records {
    profiles: Vec<Value>,
    batches: Vec<Value>,
    results: Vec<Value>,
}

fn sort_by_key(rows: &mut [Value], key: &str) {
    rows.sort_by(|left, right| {
        left[key]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(right[key].as_str().unwrap_or_default().encode_utf16())
    });
}

impl Records {
    fn append(
        &mut self,
        scope: &Value,
        producer: &Value,
        configuration: &str,
        schema: &str,
        facts: &[Value],
    ) -> Result<(), Failure> {
        let facts = facts.iter().map(wire_fact).collect::<Result<Vec<_>, _>>()?;
        let fact_kinds = facts
            .iter()
            .map(|fact| frame(fact, "kind"))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let language = scope["language"]
            .as_str()
            .ok_or("missing profile language")?;
        let source_digest = frame(scope, "sourceStateDigest")?;
        let mut ids = Vec::new();
        for kind in &fact_kinds {
            let id = if language == "repository" {
                format!(
                    "repository:repository:{}:{schema}",
                    frame(scope, "selectedPathSetDigest")?
                )
            } else {
                digest_canonical(&json!({"factKind":kind,"scope":scope,"producer":producer,
                    "producerConfigurationDigest":configuration,"factSchemaDigest":schema}))?
            };
            let semantics = match (language, kind.as_str()) {
                ("rust", "imports") => "rust-module-imports-partial-v1",
                ("rust", _) => "rust-source-structure-v1",
                _ => "structural-source-v1",
            };
            self.profiles.push(json!({"profileId":id,"factKind":kind,"scope":scope,"producer":producer,
                "producerConfigurationDigest":configuration,"factSchemaDigest":schema,
                "evidenceContract":"source-lines-v1","resolutionSemantics":semantics,"soundnessClaim":"best-effort-static",
                "completenessClaim":if language=="rust"{"partial"}else{"producer-declared"},"negativeEvidenceEligible":false,
                "label":if language=="rust"{"partial"}else{"structural"}}));
            ids.push(id);
        }
        let batch_id = digest_canonical(
            &json!({"scope":scope,"producer":producer,"producerConfigurationDigest":configuration,
            "factSchemaDigest":schema,"facts":facts}),
        )?;
        let result_id = digest_canonical(&json!({"batchId":batch_id,"sourceDigest":source_digest,
            "producerConfigurationDigest":configuration,"factSchemaDigest":schema}))?;
        self.batches.push(json!({"schemaVersion":1,"batchId":batch_id,"scope":scope,"producer":producer,
            "producerConfigurationDigest":configuration,"factSchemaDigest":schema,"sourceDigest":source_digest,
            "factKinds":fact_kinds,"capabilityProfileIds":ids,"evidenceContract":"source-lines-v1","facts":facts}));
        self.results.push(
            json!({"resultId":result_id,"status":"completed","producer":producer,"scope":scope,
            "factBatchId":batch_id}),
        );
        Ok(())
    }
}

fn source_role(path: &str, language: &str) -> &'static str {
    if is_test_target(path) {
        "test"
    } else if language == "rust" {
        "source"
    } else {
        "document"
    }
}

fn artifact_file(path: &str, contents: &str, language: &str) -> Value {
    json!({"relPath":path,"role":source_role(path, language),
        "language":language,"content":contents.replace("\r\n","\n")})
}

fn sidecar(
    repository: &str,
    root: &str,
    files: &BTreeMap<String, String>,
    config: &Value,
    subset: &Value,
) -> Result<Value, Failure> {
    let configuration = digest_canonical(config)?;
    let legacy_schema =
        json!({"schemaVersion":1,"facts":["node","edge"],"evidence":"source-lines-v1"});
    let legacy_digest = digest_canonical(&legacy_schema)?;
    let mut runtime_schema = legacy_schema;
    runtime_schema["languages"] = json!(["typescript", "python", "rust", "markdown", "sql"]);
    let runtime_digest = digest_canonical(&runtime_schema)?;
    let ts = json!({"identity":"@semantic-context/ts-analyzer","version":"0.1.0"});
    let rust = json!({"identity":"@semantic-context/rust-analyzer","version":"0.1.0"});
    let repo_fact = json!({"factType":"node","ordinal":0,"id":repository,"kind":"repository","name":repository.strip_prefix("repo:").ok_or("invalid repository identity")?,
        "metadata":{"root":root},"evidence":[],"tags":[]});
    let mut records = Records::default();
    records.append(
        &scope(repository, &[], &json!([]), "repository", false, None)?,
        &ts,
        &configuration,
        &legacy_digest,
        &[repo_fact],
    )?;
    let by_path = array(subset, "batches")?
        .iter()
        .map(|batch| Ok((frame(batch, "path")?, batch)))
        .collect::<Result<BTreeMap<_, _>, Failure>>()?;
    let mut ledger = Vec::new();
    let mut inputs = Vec::new();
    let mut paths = Vec::new();
    for item in array(subset, "items")? {
        let path = frame(item, "path")?;
        let language = frame(item, "language")?;
        let analyzed = item["outcome"] == "analyzed";
        let selected = item["selected"] == "selected";
        let input = if selected {
            paths.push(path.clone());
            let contents = files.get(&path).ok_or("missing source")?;
            let source = artifact_file(&path, contents, &language);
            inputs.push(source.clone());
            source
        } else {
            json!({"relPath":path,"language":language,"selectionDecision":"excluded",
                "analysisOutcome":"not_applicable","reason":"INCLUDE_MISS"})
        };
        let scope = scope(
            repository,
            &[&path],
            &input,
            &language,
            analyzed,
            item.get("edition"),
        )?;
        let producer = if language == "rust" { &rust } else { &ts };
        let mut entry = json!({"candidateIdentity":format!("{language}:{path}"),"scope":scope,
            "selectionDecision":item["selected"],"analysisOutcome":item["outcome"],
            "selectionReasons":item["selectionReasons"],"analysisReasons":item["analysisReasons"]});
        if analyzed {
            entry["selectedProducer"] = producer.clone();
            records.append(
                &scope,
                producer,
                &configuration,
                &runtime_digest,
                array(by_path[&path], "facts")?,
            )?;
        }
        ledger.push(entry);
    }
    sort_by_key(&mut ledger, "candidateIdentity");
    sort_by_key(&mut records.profiles, "profileId");
    sort_by_key(&mut records.results, "resultId");
    sort_by_key(&mut records.batches, "batchId");
    let source_digest = digest_canonical(&json!(inputs))?;
    let output_scope = json!({"repositoryIdentity":repository,"sourceStateDigest":source_digest,
        "selectedPathSetDigest":digest_canonical(&json!(paths))?,"selectedPaths":paths,"language":"repository"});
    Ok(
        json!({"schemaVersion":1,"scope":output_scope,"producerConfigurationDigest":configuration,
        "factSchemaDigest":runtime_digest,"sourceDigest":source_digest,"capabilityProfiles":records.profiles,
        "discoveryLedger":ledger,"producerResults":records.results,"factBatches":records.batches}),
    )
}

fn fnv1a(text: &str) -> u32 {
    text.encode_utf16().fold(0x811c9dc5, |state, unit| {
        (state ^ u32::from(unit)).wrapping_mul(0x01000193)
    })
}

fn evidence_id(evidence: &Value) -> Result<String, Failure> {
    Ok(format!(
        "ev:{}:{}:{}:{}",
        frame(evidence, "sourceKind")?,
        frame(evidence, "filePath")?,
        evidence["startLine"].as_u64().unwrap_or(0),
        evidence["endLine"].as_u64().unwrap_or(0)
    ))
}

fn type_claim(node: &Value) -> Result<Value, Failure> {
    let name = frame(node, "name")?;
    let statement = format!("Exported type \"{name}\" is a public, compiler-enforced contract.");
    let fold: String = statement
        .to_lowercase()
        .nfkd()
        .filter(char::is_ascii)
        .collect();
    let slug = fold
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let id = frame(node, "id")?;
    let key = fnv1a(&format!("{id}::{statement}"));
    let ids = array(node, "evidence")?
        .iter()
        .map(evidence_id)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(
        json!({"id":format!("claim:contract:{}-{key:08x}",&slug[..slug.len().min(40)]),
        "kind":"contract","statement":statement,"subjectNodeIds":[id],"evidenceIds":ids,"authority":0.95,
        "freshness":0.9,"confidence":context_scoring::compute_confidence(0.95,0.9,1.0)?,
        "verificationStatus":"statically_verified","tags":["contract","exported"]}),
    )
}

fn rows(root: &str, files: &BTreeMap<String, String>, subset: &Value) -> Result<Value, Failure> {
    let docs: Vec<_> = files
        .iter()
        .filter(|(path, _)| selected(path) == Some("markdown"))
        .map(|(path, contents)| (path.as_str(), contents.as_str()))
        .collect();
    let mut rows = semctx_markdown_index::project_documents(root, &docs)?;
    let mut evidence = BTreeMap::new();
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut claims = Vec::new();
    for batch in array(subset, "batches")? {
        if !frame(batch, "path")?.ends_with(".rs") {
            continue;
        }
        for fact in array(batch, "facts")? {
            for source in array(fact, "evidence")? {
                let id = evidence_id(source)?;
                let mut record = source.clone();
                record["id"] = json!(id);
                evidence.entry(id).or_insert(record);
            }
            if fact["factType"] == "node" {
                let mut node = wire_fact(fact)?;
                let object = node.as_object_mut().ok_or("invalid node")?;
                object.shift_remove("factType");
                object.shift_remove("ordinal");
                if node["kind"] == "type" && node["exported"] == true {
                    claims.push(type_claim(&node)?);
                }
                nodes.push(node);
            } else {
                let kind = frame(fact, "kind")?;
                let from = frame(fact, "from")?;
                let to = frame(fact, "to")?;
                let hash = fnv1a(&format!("{from}->{to}"));
                edges.push(
                    json!({"id":format!("edge:{kind}:{hash:08x}"),"kind":kind,"from":from,"to":to,
                    "evidence":fact["evidence"],"metadata":fact["metadata"]}),
                );
            }
        }
    }
    for (field, values) in [
        ("/graph/nodes", nodes),
        ("/graph/edges", edges),
        ("/evidence", evidence.into_values().collect()),
        ("/claims", claims),
    ] {
        let current = rows
            .pointer_mut(field)
            .and_then(Value::as_array_mut)
            .ok_or("missing repository rows")?;
        current.extend(values);
        if field == "/graph/edges" {
            let mut counts = BTreeMap::<String, usize>::new();
            for edge in current.iter() {
                let kind = frame(edge, "kind")?;
                let from = frame(edge, "from")?;
                let to = frame(edge, "to")?;
                let short = format!("edge:{kind}:{:08x}", fnv1a(&format!("{from}->{to}")));
                *counts.entry(short).or_default() += 1;
            }
            for edge in current.iter_mut() {
                let kind = frame(edge, "kind")?;
                let from = frame(edge, "from")?;
                let to = frame(edge, "to")?;
                let existing_id = frame(edge, "id")?;
                let short = format!("edge:{kind}:{:08x}", fnv1a(&format!("{from}->{to}")));
                if counts.get(&short).copied().unwrap_or_default() > 1 {
                    let digest = digest_canonical(&json!(["edge-v1", kind, from, to]))?;
                    edge["id"] = json!(format!("{short}:{digest}"));
                } else if existing_id.starts_with(&format!("{short}:sha256:")) {
                    edge["id"] = json!(existing_id);
                } else {
                    edge["id"] = json!(short);
                }
            }
        } else if field == "/claims" {
            let mut counts = BTreeMap::<String, usize>::new();
            for item in current.iter() {
                let id = frame(item, "id")?;
                let short = id.split_once(":sha256:").map_or(id.as_str(), |(s, _)| s);
                *counts.entry(short.to_owned()).or_default() += 1;
            }
            for item in current.iter_mut() {
                let id = frame(item, "id")?;
                let short = id
                    .split_once(":sha256:")
                    .map_or(id.as_str(), |(s, _)| s)
                    .to_owned();
                if counts.get(&short).copied().unwrap_or_default() > 1 {
                    let key = json!([
                        "claim-v1",
                        item["kind"],
                        item["subjectNodeIds"],
                        item["statement"]
                    ]);
                    let digest = digest_canonical(&key)?;
                    item["id"] = json!(format!("{short}:{digest}"));
                } else {
                    item["id"] = json!(short);
                }
            }
        }
        sort_by_key(current, "id");
        if current
            .windows(2)
            .any(|pair| pair[0]["id"] == pair[1]["id"])
        {
            return Err("conflicting projection identity".into());
        }
    }
    Ok(rows)
}

fn workspace(repository: &str, name: &str, rows: &Value) -> Result<Value, Failure> {
    let evidence = json!([{"manifestPath":"Cargo.toml","field":"package.name","value":name}]);
    let mut edges = Vec::new();
    for node in array(&rows["graph"], "nodes")? {
        if matches!(node["kind"].as_str(), Some("document" | "module" | "test")) {
            let id = frame(node, "id")?;
            edges.push(json!({"id":format!("contained_in_workspace:{id}->workspace:."),"kind":"contained_in_workspace",
                "from":id,"to":"workspace:.","evidence":evidence}));
        }
    }
    edges.push(json!({"id":format!("workspace_member_of:workspace:.->{repository}"),"kind":"workspace_member_of",
        "from":"workspace:.","to":repository,"evidence":evidence}));
    Ok(
        json!({"schemaVersion":1,"repositoryId":repository,"nodes":[{"id":"workspace:.","kind":"package","root":".",
        "identity":name,"evidence":evidence}],"edges":edges,"candidates":[],"diagnostics":[]}),
    )
}

#[derive(PartialEq, Eq)]
pub(crate) struct CleanGit {
    status: Vec<u8>,
    state: Value,
    head: String,
}

#[cfg(all(any(unix, windows), feature = "sealed-recorded-reader"))]
impl CleanGit {
    pub(super) fn state(&self) -> &Value {
        &self.state
    }
}
pub(crate) fn baseline_missing(root: &Path) -> bool {
    root.join(".semctx/verification-state.json")
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

fn ordinary_index_paths(root: &Path, files: &BTreeMap<String, String>) -> Result<(), Failure> {
    let output = proof(root, &["ls-files", "-v", "-z"])?;
    let records = std::str::from_utf8(&output)?
        .strip_suffix('\0')
        .ok_or("incomplete Git index inventory")?;
    let mut paths = BTreeSet::new();
    for record in records.split('\0') {
        let path = record
            .strip_prefix("H ")
            .ok_or("unsupported local Git index flags")?;
        if !files.contains_key(path) || !paths.insert(path) {
            return Err("unsupported Git index inventory".into());
        }
    }
    if paths.len() != files.len() {
        return Err("collected sources differ from the Git index inventory".into());
    }
    Ok(())
}

fn verify_head_blobs(
    root: &Path,
    head: &str,
    files: &BTreeMap<String, String>,
) -> Result<(), Failure> {
    let output = proof(root, &["ls-tree", "-r", "-z", "--full-tree", head])?;
    let records = std::str::from_utf8(&output)?
        .strip_suffix('\0')
        .ok_or("incomplete Git HEAD inventory")?;
    let mut paths = BTreeSet::new();
    for record in records.split('\0') {
        let (header, path) = record.split_once('\t').ok_or("invalid Git HEAD entry")?;
        let (mode, object) = header
            .split_once(" blob ")
            .ok_or("expected ordinary HEAD blob")?;
        if !matches!(mode, "100644" | "100755")
            || object.len() != head.len()
            || !object
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            || !paths.insert(path)
        {
            return Err("unsupported Git HEAD entry".into());
        }
        let bytes = files
            .get(path)
            .ok_or("unsupported Git HEAD inventory")?
            .as_bytes();
        let blob = semctx_git_observation::read_local_git_blob(root, object, bytes.len() + 1)?;
        if blob != bytes {
            return Err("collected source differs from its Git HEAD blob".into());
        }
    }
    if paths.len() != files.len() {
        return Err("collected sources differ from the Git HEAD inventory".into());
    }
    Ok(())
}

pub(crate) fn observe(root: &Path, files: &BTreeMap<String, String>) -> Result<CleanGit, Failure> {
    ordinary_index_paths(root, files)?;
    let state = semctx_verification_state_native::capture_clean_git_state(root)?;
    let head = frame(&state, "headCommit")?;
    verify_head_blobs(root, &head, files)?;
    let status = proof(
        root,
        &[
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--",
            ".",
        ],
    )?;
    if observe_clean_status(&status).map_err(|_| "repository is outside clean Git scope")? != head {
        return Err("independent Git observations disagree".into());
    }
    Ok(CleanGit {
        status,
        state,
        head,
    })
}

pub(crate) struct Capture<'a> {
    pub time: &'a str,
    pub git: &'a CleanGit,
    pub version: &'a str,
}

pub(crate) fn prepare(
    root: &Path,
    files: &BTreeMap<String, String>,
    config: &Value,
    name: &str,
    subset: &Value,
    capture: Capture<'_>,
) -> Result<Value, Failure> {
    let root_name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("unsupported root name")?;
    let root_text = root.to_str().ok_or("unsupported root")?;
    let repository = format!("repo:{root_name}");
    let sidecar = sidecar(&repository, root_text, files, config, subset)?;
    let rows = rows(root_text, files, subset)?;
    let workspace = workspace(&repository, name, &rows)?;
    let plane = prepare_plane_a(
        &rows,
        &sidecar,
        &workspace,
        &rows["unresolvedReferences"],
        capture.time,
        &capture.git.head,
    )?;
    let analysis_files: Vec<_> = files
        .iter()
        .filter_map(|(path, contents)| {
            selected(path).map(|language| {
                let text = if language == "rust" {
                    contents.clone()
                } else {
                    contents.replace("\r\n", "\n")
                };
                json!({"path":path,"role":source_role(path, language),
            "contentHash":fingerprint("analysis-input-content",&text)})
            })
        })
        .collect();
    let cargo = files
        .get("Cargo.toml")
        .ok_or("missing retained Cargo manifest")?;
    let manifest = json!({"config":config,"rustInputs":{"files":[{"path":"Cargo.toml","content":cargo}],"rejected":[]},
        "files":analysis_files});
    let analysis = fingerprint("analysis-input-manifest", &canonical_json(&manifest)?);
    let publication = prepare_publication(
        root,
        PublicationInput {
            captured_at: capture.time.to_owned(),
            repository_identity: repository,
            git_status: capture.git.status.clone(),
            repository_graph_hash: plane.graph_hash,
            analysis_input_hash: analysis,
            tracked_patch: Vec::new(),
            plane_a_index_snapshot_hash: plane.snapshot_hash,
            store_schema_version: 1,
            tool_version: capture.version.to_owned(),
            attestation_absent: true,
        },
    )
    .map_err(|error| format!("{error:?}"))?;
    let mut metadata = plane.metadata;
    metadata.extend(publication.metadata);
    metadata.insert("schema_version".to_owned(), "1".to_owned());
    Ok(json!({"metadata":metadata,"seal":publication.seal,"rows":rows}))
}
