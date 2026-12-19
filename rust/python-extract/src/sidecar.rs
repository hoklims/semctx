mod acquire;
#[cfg(feature = "mixed-source-proof-witness")]
mod mixed_source_proof;
#[cfg(feature = "mixed-source-proof-witness")]
pub use mixed_source_proof::verify_single_mixed_python_source;

use crate::graph::{edge_endpoints_hash, python_sidecar_facts};
use crate::{PythonGraphFile, PythonGraphInput, PythonGraphRole};
use acquire::{Selection, Sources, acquire};
use semctx_canonical::{canonical_json, digest_canonical};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

type Failure = Box<dyn std::error::Error>;

pub fn python_setup_polyglot_fragment(root: &Path) -> Result<Value, Failure> {
    analyze_repository(root, Selection::SetupPolyglot)
}

#[cfg(feature = "pinned-lezer")]
pub fn python_composition_fragment(
    config: &Value,
    path: &str,
    contents: &str,
) -> Result<Value, Failure> {
    single_python_source_fragment(config, path, contents, SingleSourceWorkspace::Standalone)
}

#[cfg(feature = "pinned-lezer")]
pub fn python_workspace_document_fragment(
    config: &Value,
    path: &str,
    contents: &str,
    package: &str,
    document_id: &str,
) -> Result<Value, Failure> {
    single_python_source_fragment(
        config,
        path,
        contents,
        SingleSourceWorkspace::Document {
            package,
            document_id,
        },
    )
}

#[cfg(feature = "pinned-lezer")]
enum SingleSourceWorkspace<'a> {
    Standalone,
    #[cfg(feature = "mixed-source-proof-witness")]
    RootScope,
    Document {
        package: &'a str,
        document_id: &'a str,
    },
}

#[cfg(feature = "pinned-lezer")]
fn single_python_source_fragment(
    config: &Value,
    path: &str,
    contents: &str,
    workspace: SingleSourceWorkspace<'_>,
) -> Result<Value, Failure> {
    let root = Path::new(text(config, "repositoryRoot")?);
    let name = root
        .file_name()
        .and_then(|part| part.to_str())
        .ok_or("missing repository name")?;
    let repository = format!("repo:{name}");
    let mut sources = Sources::default();
    sources.root_workspace = !matches!(workspace, SingleSourceWorkspace::Standalone);
    let workspace_member = match workspace {
        SingleSourceWorkspace::Document {
            package,
            document_id,
        } => Some((package, document_id)),
        _ => None,
    };
    if workspace_member.is_some() {
        sources
            .excluded_paths
            .push(("pyproject.toml".into(), "unknown"));
    }
    sources.files.push(PythonGraphFile {
        rel_path: Cow::Owned(path.to_owned()),
        role: PythonGraphRole::Source,
        content: Cow::Owned(contents.to_owned()),
    });
    let (sidecar, _) = sidecar_rows(
        &repository,
        name,
        text(config, "repositoryRoot")?,
        config,
        sources,
        Selection::PythonOnly,
        crate::ExtractionPolicy::Strict,
    )?;
    if sidecar["discoveryLedger"][0]["analysisReasons"] != json!([]) {
        return Err("unsupported partial Python composition".into());
    }
    let mut rows = python_graph_rows(&sidecar, false)?;
    rows["claims"] = json!([]);
    let mut fragment = json!({"sidecar": sidecar, "rows": rows});
    if let Some((package, document)) = workspace_member {
        fragment["workspace"] = workspace_fragment(
            &repository,
            Some((package, "pyproject.toml", "project.name")),
            [format!("mod:{path}"), document.to_owned()],
        );
    }
    Ok(fragment)
}

pub fn python_sidecar(root: &Path) -> Result<Value, Failure> {
    analyze_repository(root, Selection::PythonOnly)
}

#[cfg(feature = "pinned-lezer")]
pub fn python_index_config(root: &Path) -> Result<String, Failure> {
    acquire::raw_index_config(root)
}

#[cfg(feature = "pinned-lezer")]
pub fn python_index_inputs(root: &Path) -> Result<Value, Failure> {
    index_inputs(root, &BTreeMap::new())
}

#[cfg(feature = "pinned-lezer")]
pub fn reconstruct_python_index_inputs(
    root: &Path,
    committed_sources: &BTreeMap<String, String>,
) -> Result<Value, Failure> {
    if !matches!(committed_sources.len(), 1 | 2) {
        return Err("unsupported committed Python source scope".into());
    }
    index_inputs(root, committed_sources)
}

#[cfg(feature = "pinned-lezer")]
fn index_inputs(root: &Path, preimage: &BTreeMap<String, String>) -> Result<Value, Failure> {
    let selection = Selection::PythonOnly;
    let (root, config, mut sources, raw_config) = acquire(root, selection)?;
    for (path, contents) in preimage {
        substitute_committed_python_source(&mut sources, path, contents)?;
    }
    let source_digests: BTreeMap<_, _> = sources
        .files
        .iter()
        .map(|file| {
            (
                file.rel_path.to_string(),
                format!("{:x}", Sha256::digest(file.content.as_bytes())),
            )
        })
        .collect();
    let (sidecar, workspace, analysis_input_hash) =
        build_sidecar(root, config, sources, selection)?;
    let rows = python_graph_rows(&sidecar, true)?;
    Ok(
        json!({"sidecar": sidecar, "workspace": workspace, "rows": rows,
        "analysisInputHash": analysis_input_hash, "sourceDigests": source_digests, "rawConfig": raw_config}),
    )
}

#[cfg(feature = "pinned-lezer")]
fn substitute_committed_python_source(
    sources: &mut Sources,
    path: &str,
    contents: &str,
) -> Result<(), Failure> {
    let file = sources
        .files
        .iter_mut()
        .find(|file| file.rel_path == path)
        .ok_or("committed Python source is outside the captured selection")?;
    if contents.len() > 1024 * 1024 || contents.contains(['\0', '\r']) {
        return Err("unsupported committed Python source".into());
    }
    file.content = Cow::Owned(contents.to_owned());
    Ok(())
}

fn analyze_repository(root: &Path, selection: Selection) -> Result<Value, Failure> {
    let (root, config, sources, _) = acquire(root, selection)?;
    let (sidecar, workspace, analysis_input_hash) =
        build_sidecar(root, config, sources, selection)?;
    Ok(match selection {
        Selection::PythonOnly => json!({"sidecar": sidecar, "workspaceProjection": workspace}),
        #[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
        Selection::WorkspaceLedgerProbe => {
            return Err("use the dedicated workspace ledger probe".into());
        }
        Selection::SetupPolyglot => {
            let graph_rows = python_graph_rows(&sidecar, false)?;
            json!({"sidecarFragment": sidecar, "workspaceFragment": workspace,
                "analysisInputHash": analysis_input_hash, "pythonGraphRows": graph_rows})
        }
    })
}

fn build_sidecar(
    canonical_root: PathBuf,
    config: Value,
    sources: Sources,
    selection: Selection,
) -> Result<(Value, Value, String), Failure> {
    let root_name = canonical_root
        .file_name()
        .and_then(|part| part.to_str())
        .ok_or("unrepresentable repository name")?;
    let root_path = canonical_root
        .to_str()
        .ok_or("repository root is not UTF-8")?;
    let identity = format!("repo:{root_name}");
    let package_name = match selection {
        Selection::PythonOnly => None,
        #[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
        Selection::WorkspaceLedgerProbe => {
            return Err("use the dedicated workspace ledger probe".into());
        }
        Selection::SetupPolyglot => Some(bound_companions(&sources)?),
    };
    let workspace = workspace_fragment(
        &identity,
        package_name
            .as_deref()
            .map(|name| (name, "package.json", "name")),
        sources.files.iter().map(python_workspace_source_id),
    );
    let (sidecar, analysis_input_hash) = sidecar_rows(
        &identity,
        root_name,
        root_path,
        &config,
        sources,
        selection,
        if selection == Selection::PythonOnly {
            crate::ExtractionPolicy::ReadOnlyPreview
        } else {
            crate::ExtractionPolicy::Strict
        },
    )?;
    Ok((sidecar, workspace, analysis_input_hash))
}

fn compare(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SidecarRows {
    capability_profiles: Vec<Value>,
    fact_batches: Vec<Value>,
    producer_results: Vec<Value>,
    discovery_ledger: Vec<Value>,
}

struct Producer<'a> {
    identity: Value,
    configuration_digest: &'a str,
    schema_digest: &'a str,
    repository: bool,
    bun_wire_order: bool,
}

impl SidecarRows {
    fn append(
        &mut self,
        producer: &Producer<'_>,
        scope: &Value,
        facts: &[Value],
        reasons: &Value,
    ) -> Result<(), Failure> {
        let mut fact_kinds = facts
            .iter()
            .map(|fact| text(fact, "kind"))
            .collect::<Result<Vec<_>, _>>()?;
        fact_kinds.sort_by(|left, right| compare(left, right));
        fact_kinds.dedup();
        let partial = reasons
            .as_array()
            .is_some_and(|reasons| !reasons.is_empty());
        let mut profile_ids = Vec::new();
        for kind in &fact_kinds {
            let profile_id = if producer.repository {
                format!(
                    "repository:repository:{}:{}",
                    text(scope, "selectedPathSetDigest")?,
                    producer.schema_digest
                )
            } else {
                digest_canonical(&json!({
                    "factKind": kind, "scope": scope, "producer": producer.identity,
                    "producerConfigurationDigest": producer.configuration_digest,
                    "factSchemaDigest": producer.schema_digest
                }))?
            };
            let semantics = if producer.repository {
                "structural-source-v1"
            } else {
                "python-static-local-imports-v1"
            };
            let mut profile = json!({
                "profileId": profile_id, "factKind": kind, "scope": scope, "producer": producer.identity,
                "producerConfigurationDigest": producer.configuration_digest, "factSchemaDigest": producer.schema_digest,
                "evidenceContract": "source-lines-v1", "resolutionSemantics": semantics,
                "soundnessClaim": "best-effort-static"
            });
            let completeness = json!(if partial {
                "partial"
            } else {
                "producer-declared"
            });
            if producer.bun_wire_order {
                profile["completenessClaim"] = completeness;
                profile["negativeEvidenceEligible"] = json!(false);
            } else {
                profile["negativeEvidenceEligible"] = json!(false);
                profile["completenessClaim"] = completeness;
            }
            profile["label"] = json!(if partial { "partial" } else { "structural" });
            self.capability_profiles.push(profile);
            profile_ids.push(profile_id);
        }
        let source_digest = text(scope, "sourceStateDigest")?;
        let batch_id = digest_canonical(&json!({
            "scope": scope, "producer": producer.identity,
            "producerConfigurationDigest": producer.configuration_digest, "factSchemaDigest": producer.schema_digest,
            "facts": facts
        }))?;
        let mut batch = json!({
            "schemaVersion": 1, "batchId": batch_id, "scope": scope, "producer": producer.identity,
            "producerConfigurationDigest": producer.configuration_digest, "factSchemaDigest": producer.schema_digest
        });
        if !producer.bun_wire_order {
            batch["evidenceContract"] = json!("source-lines-v1");
        }
        batch["sourceDigest"] = json!(source_digest);
        batch["factKinds"] = json!(fact_kinds);
        batch["capabilityProfileIds"] = json!(profile_ids);
        if producer.bun_wire_order {
            batch["evidenceContract"] = json!("source-lines-v1");
        }
        batch["facts"] = json!(facts);
        self.fact_batches.push(batch);
        let result_id = digest_canonical(&json!({
            "batchId": batch_id, "sourceDigest": source_digest,
            "producerConfigurationDigest": producer.configuration_digest, "factSchemaDigest": producer.schema_digest
        }))?;
        self.producer_results.push(json!({
            "resultId": result_id, "status": "completed", "producer": producer.identity,
            "scope": scope, "factBatchId": batch_id
        }));
        Ok(())
    }

    fn sort(&mut self) {
        for (values, field) in [
            (&mut self.capability_profiles, "profileId"),
            (&mut self.discovery_ledger, "candidateIdentity"),
            (&mut self.fact_batches, "batchId"),
            (&mut self.producer_results, "resultId"),
        ] {
            values.sort_by(|left, right| {
                compare(
                    left[field].as_str().unwrap_or_default(),
                    right[field].as_str().unwrap_or_default(),
                )
            });
        }
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Failure> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("missing expected {key}").into())
}

fn scope(
    repository: &str,
    language: &str,
    paths: &[&str],
    source_digest: &str,
) -> Result<Value, Failure> {
    let mut scope = json!({
        "repositoryIdentity": repository, "language": language,
        "sourceStateDigest": source_digest, "selectedPaths": paths,
        "selectedPathSetDigest": digest_canonical(&json!(paths))?
    });
    if language == "python" {
        scope["dialectVersion"] = json!("<=3.12");
    }
    Ok(scope)
}

fn python_facts(facts: &[Value], workspace_probe: bool) -> Result<Vec<Value>, Failure> {
    let mut keyed = Vec::with_capacity(facts.len());
    for fact in facts {
        let identity = if fact["factType"] == "node" {
            text(fact, "id")?.to_owned()
        } else {
            format!(
                "{}:{}:{}",
                text(fact, "kind")?,
                text(fact, "from")?,
                text(fact, "to")?
            )
        };
        let fact = if workspace_probe {
            let mut ordered = json!({"factType": fact["factType"], "ordinal": 0});
            for (field, value) in fact.as_object().ok_or("expected Python fact object")? {
                if field != "factType" && field != "ordinal" {
                    ordered[field] = value.clone();
                }
            }
            ordered
        } else {
            let mut fact = fact.clone();
            fact["ordinal"] = json!(0);
            fact
        };
        keyed.push((identity, digest_canonical(&fact)?, fact));
    }
    keyed.sort_by(|left, right| compare(&left.0, &right.0).then(left.1.cmp(&right.1)));
    Ok(keyed
        .into_iter()
        .enumerate()
        .map(|(ordinal, (_, _, mut fact))| {
            fact["ordinal"] = json!(ordinal);
            fact
        })
        .collect())
}

const PRODUCT_VERSIONS: &str = include_str!("../../assets/product-versions.json");

fn producer_identity(versions: &Value, key: &str) -> Result<Value, Failure> {
    let manifest = &versions[key];
    Ok(json!({"identity": text(manifest, "name")?, "version": text(manifest, "version")?}))
}

fn sidecar_rows(
    repository: &str,
    name: &str,
    root: &str,
    config: &Value,
    sources: Sources,
    selection: Selection,
    extraction_policy: crate::ExtractionPolicy,
) -> Result<(Value, String), Failure> {
    let configuration_digest = digest_canonical(config)?;
    let legacy_schema =
        json!({"schemaVersion": 1, "facts": ["node", "edge"], "evidence": "source-lines-v1"});
    let legacy_schema_digest = digest_canonical(&legacy_schema)?;
    let mut runtime_schema = legacy_schema;
    runtime_schema["languages"] = json!(["typescript", "python", "rust", "markdown", "sql"]);
    let schema_digest = digest_canonical(&runtime_schema)?;
    let workspace_probe = selection.workspace_ledger_probe();
    let bun_wire_order = workspace_probe
        || (selection == Selection::PythonOnly
            && extraction_policy == crate::ExtractionPolicy::Strict);
    let scoped = |language: &str, paths: &[&str], source_digest: &str, workspace: bool| {
        if bun_wire_order {
            let mut output = json!({
                "repositoryIdentity": repository, "sourceStateDigest": source_digest,
                "selectedPathSetDigest": digest_canonical(&json!(paths))?, "selectedPaths": paths,
            });
            if workspace {
                output["workspaceUnitId"] = json!("workspace:.");
            }
            output["language"] = json!(language);
            if language == "python" {
                output["dialectVersion"] = json!("<=3.12");
            }
            Ok(output)
        } else {
            let mut output = scope(repository, language, paths, source_digest)?;
            if workspace {
                output["workspaceUnitId"] = json!("workspace:.");
            }
            Ok::<Value, Failure>(output)
        }
    };
    let versions: Value = serde_json::from_str(PRODUCT_VERSIONS)?;
    let legacy = Producer {
        identity: producer_identity(&versions, "tsAnalyzer")?,
        configuration_digest: &configuration_digest,
        schema_digest: &legacy_schema_digest,
        repository: true,
        bun_wire_order,
    };
    let python = Producer {
        identity: producer_identity(&versions, "pythonAnalyzer")?,
        configuration_digest: &configuration_digest,
        schema_digest: &schema_digest,
        repository: false,
        bun_wire_order,
    };
    let graph_input = PythonGraphInput {
        repository_identity: Cow::Borrowed(repository),
        files: sources.files,
    };
    let facts = python_sidecar_facts(&graph_input, extraction_policy)?;
    let mut rows = SidecarRows::default();
    let empty_source_digest = digest_canonical(&json!([]))?;
    rows.append(
        &legacy,
        &scoped("repository", &[], &empty_source_digest, false)?,
        &[
            json!({"factType": "node", "ordinal": 0, "id": repository, "kind": "repository",
            "name": name, "metadata": {"root": root}, "evidence": [], "tags": []}),
        ],
        &json!([]),
    )?;

    let file_has_workspace = selection == Selection::SetupPolyglot || sources.root_workspace;
    #[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
    let file_has_workspace =
        file_has_workspace || workspace_probe && sources.root_pyproject.is_some();
    let mut source_inputs = sources.typescript_sources;
    for file in &graph_input.files {
        let path = file.rel_path.as_ref();
        let source = json!({
            "relPath": path, "role": file.role, "language": "python",
            "content": file.content.replace("\r\n", "\n")
        });
        let file_scope = scoped(
            "python",
            &[path],
            &digest_canonical(&source)?,
            file_has_workspace,
        )?;
        source_inputs.push(source);
        let data = facts["factsByPath"][path]
            .as_array()
            .ok_or("missing scope facts")?;
        let reasons = facts["reasonsByPath"]
            .get(path)
            .cloned()
            .unwrap_or_else(|| json!([]));
        rows.append(
            &python,
            &file_scope,
            &python_facts(data, bun_wire_order)?,
            &reasons,
        )?;
        rows.discovery_ledger.push(json!({
            "candidateIdentity": format!("python:{path}"), "scope": file_scope,
            "selectionDecision": "selected", "analysisOutcome": "analyzed", "selectionReasons": [],
            "analysisReasons": reasons, "selectedProducer": python.identity
        }));
    }
    for (path, language) in &sources.excluded_paths {
        let candidate = json!({
            "relPath": path, "language": language, "selectionDecision": "excluded",
            "analysisOutcome": "not_applicable", "reason": "INCLUDE_MISS"
        });
        let file_scope = scoped(
            if workspace_probe { language } else { "unknown" },
            &[path],
            &digest_canonical(&candidate)?,
            false,
        )?;
        rows.discovery_ledger.push(json!({
            "candidateIdentity": format!("{language}:{path}"), "scope": file_scope,
            "selectionDecision": "excluded", "analysisOutcome": "not_applicable",
            "selectionReasons": ["INCLUDE_MISS"], "analysisReasons": ["INCLUDE_MISS"]
        }));
    }
    rows.sort();
    source_inputs.sort_by(|left, right| {
        compare(
            left["relPath"].as_str().unwrap_or_default(),
            right["relPath"].as_str().unwrap_or_default(),
        )
    });
    let selected_paths = source_inputs
        .iter()
        .map(|source| text(source, "relPath"))
        .collect::<Result<Vec<_>, _>>()?;
    let source_digest = digest_canonical(&json!(source_inputs))?;
    let analysis_input_hash =
        analysis_input_hash(config, &source_inputs, sources.root_tsconfig.as_deref())?;
    let output_scope = scoped("repository", &selected_paths, &source_digest, false)?;
    if workspace_probe {
        return Ok((
            json!({
                "schemaVersion": 1, "scope": output_scope, "producerConfigurationDigest": configuration_digest,
                "factSchemaDigest": schema_digest, "sourceDigest": source_digest,
                "capabilityProfiles": rows.capability_profiles, "discoveryLedger": rows.discovery_ledger,
                "producerResults": rows.producer_results, "factBatches": rows.fact_batches,
            }),
            analysis_input_hash,
        ));
    }
    let mut sidecar = serde_json::to_value(rows)?;
    sidecar["schemaVersion"] = json!(1);
    sidecar["scope"] = output_scope;
    sidecar["producerConfigurationDigest"] = json!(configuration_digest);
    sidecar["factSchemaDigest"] = json!(schema_digest);
    sidecar["sourceDigest"] = json!(source_digest);
    Ok((sidecar, analysis_input_hash))
}

fn bound_companions(sources: &Sources) -> Result<String, Failure> {
    let package: Value = serde_json::from_str(
        sources
            .root_package
            .as_deref()
            .ok_or("missing root package")?,
    )?;
    let name = text(&package, "name")?;
    if name.is_empty()
        || name.trim() != name
        || package != json!({"name": name, "private": true, "type": "module"})
    {
        return Err("unsupported root package".into());
    }
    let compiler: Value = serde_json::from_str(
        sources
            .root_tsconfig
            .as_deref()
            .ok_or("missing root TypeScript configuration")?,
    )?;
    if sources.typescript_sources.is_empty()
        || compiler
            != json!({
                "compilerOptions": {"target": "ES2022", "module": "ESNext", "moduleResolution": "bundler", "strict": true, "noEmit": true, "skipLibCheck": true, "types": []},
                "include": ["src/**/*.ts"]
            })
    {
        return Err("unsupported root TypeScript configuration".into());
    }
    Ok(name.to_owned())
}

fn python_workspace_source_id(file: &PythonGraphFile<'_>) -> String {
    let prefix = match file.role {
        PythonGraphRole::Source => "mod",
        PythonGraphRole::Test => "test",
    };
    format!("{prefix}:{}", file.rel_path)
}

fn workspace_fragment(
    repository: &str,
    package: Option<(&str, &str, &str)>,
    source_ids: impl IntoIterator<Item = String>,
) -> Value {
    let mut workspace = json!({"schemaVersion": 1, "repositoryId": repository, "nodes": [], "edges": [], "candidates": [], "diagnostics": []});
    let Some((package, manifest, field)) = package else {
        return workspace;
    };
    let evidence = json!([{"manifestPath": manifest, "field": field, "value": package}]);
    workspace["nodes"] = json!([{"id": "workspace:.", "kind": "package", "root": ".", "identity": package, "evidence": evidence}]);
    let mut edges = source_ids.into_iter().map(|id| {
        json!({"id": format!("contained_in_workspace:{id}->workspace:."), "kind": "contained_in_workspace",
            "from": id, "to": "workspace:.", "evidence": evidence})
    }).collect::<Vec<_>>();
    edges.sort_by(|left, right| {
        compare(
            left["id"].as_str().unwrap_or_default(),
            right["id"].as_str().unwrap_or_default(),
        )
    });
    edges.push(json!({"id": format!("workspace_member_of:workspace:.->{repository}"), "kind": "workspace_member_of", "from": "workspace:.", "to": repository, "evidence": evidence}));
    workspace["edges"] = json!(edges);
    workspace
}

fn hash(domain: &str, value: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(format!("semctx:{domain}:v1\0"));
    digest.update(value.as_bytes());
    format!("sha256:{:x}", digest.finalize())
}

fn analysis_input_hash(
    config: &Value,
    sources: &[Value],
    tsconfig: Option<&str>,
) -> Result<String, Failure> {
    let files = sources
        .iter()
        .map(|source| {
            Ok(json!({
                "path": text(source, "relPath")?, "role": source["role"],
                "contentHash": hash("analysis-input-content", text(source, "content")?)
            }))
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    let mut manifest = json!({"config": config, "files": files});
    if let Some(tsconfig) = tsconfig {
        manifest["configurationInputs"] = json!([{"path": "tsconfig.json",
            "contentHash": hash("analysis-input-content", &tsconfig.replace("\r\n", "\n"))}]);
    }
    Ok(hash("analysis-input-manifest", &canonical_json(&manifest)?))
}

fn ordered_ids(values: &mut [Value]) {
    values.sort_by(|left, right| {
        compare(
            left["id"].as_str().unwrap_or_default(),
            right["id"].as_str().unwrap_or_default(),
        )
    });
}

fn python_graph_rows(sidecar: &Value, full: bool) -> Result<Value, Failure> {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut identities = HashSet::new();
    let mut evidence = BTreeMap::new();
    let batches = sidecar["factBatches"]
        .as_array()
        .ok_or("missing producer batches")?;
    for batch in batches
        .iter()
        .filter(|batch| full || batch["scope"]["language"] == "python")
    {
        for fact in batch["facts"].as_array().ok_or("missing producer facts")? {
            for reference in fact["evidence"].as_array().ok_or("missing fact evidence")? {
                let source = text(reference, "sourceKind")?;
                let path = text(reference, "filePath")?;
                let start = reference["startLine"].as_u64().unwrap_or_default();
                let end = reference["endLine"].as_u64().unwrap_or_default();
                let id = format!("ev:{source}:{path}:{start}:{end}");
                evidence.entry(id.clone()).or_insert_with(|| {
                    let mut row = reference.clone();
                    row["id"] = json!(id);
                    row
                });
            }
            let mut row = fact.as_object().cloned().ok_or("expected graph fact")?;
            row.remove("factType");
            row.remove("ordinal");
            if fact["factType"] == "node" {
                nodes.push(Value::Object(row));
            } else {
                let from = text(fact, "from")?;
                let to = text(fact, "to")?;
                let kind = text(fact, "kind")?;
                let id = format!("edge:{kind}:{:08x}", edge_endpoints_hash(from, to));
                if !identities.insert(id.clone()) {
                    return Err("unsupported Python graph edge identity collision".into());
                }
                row.insert("id".into(), json!(id));
                edges.push(Value::Object(row));
            }
        }
    }
    let mut evidence = evidence.into_values().collect::<Vec<_>>();
    ordered_ids(&mut nodes);
    ordered_ids(&mut edges);
    ordered_ids(&mut evidence);
    let mut result = json!({"graph": {"nodes": nodes, "edges": edges}, "evidence": evidence});
    if full {
        result["claims"] = json!([]);
    }
    Ok(result)
}

#[cfg(feature = "pinned-lezer")]
pub fn root_pyproject_name(manifest: &str) -> Result<&str, Failure> {
    if manifest.contains(['\0', '\r']) || manifest.contains("\"\"\"") || manifest.contains("'''") {
        return Err("unsupported pyproject text shape".into());
    }
    let section = regex::Regex::new(r"^\s*\[([^\]]+)\]\s*(?:#.*)?$")?;
    let assignment = regex::Regex::new(r"^\s*name\s*=")?;
    let value = regex::Regex::new(
        r#"^\s*name\s*=\s*(?:"([A-Za-z0-9][A-Za-z0-9._-]{0,63})"|'([A-Za-z0-9][A-Za-z0-9._-]{0,63})')\s*(?:#.*)?$"#,
    )?;
    let mut project_seen = false;
    let mut project_open = false;
    let mut name = None;
    for line in manifest.lines() {
        if let Some(header) = section.captures(line) {
            let header = header.get(1).ok_or("missing pyproject section")?.as_str();
            if header.trim().starts_with("tool.uv") {
                return Err("unsupported uv workspace manifest".into());
            }
            if header != "project" && header.trim() == "project" {
                return Err("unsupported pyproject project section".into());
            }
            project_open = header == "project";
            if project_open && std::mem::replace(&mut project_seen, true) {
                return Err("duplicate pyproject project section".into());
            }
        } else if project_open && assignment.is_match(line) {
            if name.is_some() {
                return Err("duplicate pyproject project.name".into());
            }
            let parsed = value
                .captures(line)
                .ok_or("unsupported pyproject project.name")?;
            name = Some(
                parsed
                    .get(1)
                    .or_else(|| parsed.get(2))
                    .ok_or("missing pyproject project.name")?
                    .as_str(),
            );
        }
    }
    name.ok_or_else(|| "missing pyproject project.name".into())
}

#[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
pub fn workspace_ledger_probe(root: &Path) -> Result<Value, Failure> {
    workspace_ledger(root, None, &[])
}

#[cfg(all(unix, feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
pub fn workspace_ledger_with_docs_links(root: &Path, links: &[&str]) -> Result<Value, Failure> {
    workspace_ledger(root, None, links)
}

#[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
pub fn reconstruct_python_workspace_ledger(
    root: &Path,
    path: &str,
    contents: &str,
) -> Result<Value, Failure> {
    workspace_ledger(root, Some((path, contents)), &[])
}

#[cfg(all(feature = "pyproject-root-experiment", feature = "pinned-lezer"))]
fn workspace_ledger(
    root: &Path,
    preimage: Option<(&str, &str)>,
    links: &[&str],
) -> Result<Value, Failure> {
    let selection = Selection::WorkspaceLedgerProbe;
    let (canonical_root, config, mut sources, raw_config) =
        acquire::acquire_with_links(root, selection, links)?;
    if let Some((path, contents)) = preimage {
        substitute_committed_python_source(&mut sources, path, contents)?;
    }
    let raw: Value = serde_json::from_str(&raw_config)?;
    if raw
        != json!({
            "version":2, "selectionMode":"globs-v1", "languages":{"python":"on"}, "include":["**/*.py"],
            "exclude":[], "docsDirs":[], "migrationsDirs":[], "testGlobs":[], "semanticProvider":"none",
            "blockingRules":[],
        })
    {
        return Err("unsupported ordinary Python configuration".into());
    }
    let repository = canonical_root
        .file_name()
        .and_then(|component| component.to_str())
        .ok_or("missing repository name")?;
    let root = canonical_root
        .to_str()
        .ok_or("repository root is not UTF-8")?;
    let identity = format!("repo:{repository}");
    let manifest = sources.root_pyproject.as_deref();
    if manifest.is_none() && links.is_empty() {
        return Err("missing root pyproject capture".into());
    }
    let package = manifest.map(root_pyproject_name).transpose()?;
    let workspace = workspace_fragment(
        &identity,
        package.map(|name| (name, "pyproject.toml", "project.name")),
        sources.files.iter().map(python_workspace_source_id),
    );
    let mut consumed = sources
        .files
        .iter()
        .map(|file| {
            (
                file.rel_path.to_string(),
                format!("{:x}", Sha256::digest(file.content.as_bytes())),
            )
        })
        .collect::<BTreeMap<_, _>>();
    if let Some(manifest) = manifest {
        consumed.insert(
            "pyproject.toml".into(),
            format!("{:x}", Sha256::digest(manifest.as_bytes())),
        );
    }
    let (sidecar, analysis_input_hash) = sidecar_rows(
        &identity,
        repository,
        root,
        &config,
        sources,
        selection,
        crate::ExtractionPolicy::Strict,
    )?;
    Ok(json!({
        "ledger": sidecar["discoveryLedger"],
        "rows": python_graph_rows(&sidecar, true)?,
        "sidecar": sidecar,
        "workspace": workspace,
        "analysisInputHash": analysis_input_hash,
        "consumed": consumed,
        "rawConfig": raw_config,
    }))
}
