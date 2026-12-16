mod acquire;
mod facts;
mod identity;
mod prototype;
mod publication_metadata;
mod sidecar;
mod snapshot;

use semctx_git_observation::require_no_replacement_refs;
use semctx_index_publication::{
    PublicationInput, observe_markdown_publication_git, observe_setup_publication_git,
    prepare_markdown_publication, prepare_setup_publication,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

#[cfg(all(windows, target_arch = "x86_64"))]
pub use acquire::{
    SqlReconciliationDiff, capture_restored_sql_reconciliation,
    capture_unstaged_sql_reconciliation, sql_reconciliation_diff,
};

#[cfg(any(unix, windows))]
pub use acquire::revalidate_sql_v2_local_inventory;
pub use acquire::{
    capture, capture_legacy_excluded_python_edit, capture_markdown_relations_for_verify,
    capture_sql_v2_first, capture_staged_sql_reconciliation, project_legacy_head_sql_files,
    project_sql_v2_config, reconstruct_sql_v2_preimage, revalidate_ordinary_local,
};
pub use facts::legacy_sql_excluded_by_typescript;
pub use prototype::run_prototype;
pub use semctx_index_publication::repository_facts_hash;
pub use semctx_markdown_index::DocumentProjectionError;

pub fn repository_id(name: &str) -> String {
    format!("repo:{}", identity::slugify(name))
}

pub struct PreparedIndex {
    pub rows: Value,
    pub metadata: BTreeMap<String, String>,
    pub seal: Value,
}

/// Extract migration occurrences from an already captured mixed repository.
pub fn migration_facts(leaf: &str, path: &str, content: &str) -> Result<Vec<Value>, String> {
    if facts::IndexedLanguage::for_path(path) != Some(facts::IndexedLanguage::Sql)
        || path.contains(['\\', ':', '\0'])
        || path.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err("invalid SQL migration path".into());
    }
    let mut result =
        facts::extract(leaf, [Ok((path, content.to_owned()))]).map_err(map_fact_refusal)?;
    serde_json::from_value(result["facts"].take()).map_err(|e| e.to_string())
}

pub fn verify_single_plain_migration_rows(
    root: &Path,
    path: &str,
    content: &str,
    observed: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("invalid migration root")?;
    let root = root.to_str().ok_or("invalid migration repository path")?;
    if facts::IndexedLanguage::for_path(path) != Some(facts::IndexedLanguage::Sql) {
        return Err("unsupported migration path".into());
    }
    let facts = facts::extract(name, [Ok((path, content.to_owned()))])
        .map_err(|_| "unsupported retained SQL migration")?;
    let expected = snapshot::assemble(root, serde_json::from_value(facts)?)?;
    let shape = |value: &Value| value.as_array().cloned().ok_or("missing migration facts");
    let expected_nodes = shape(&expected["graph"]["nodes"])?;
    let expected_edges = shape(&expected["graph"]["edges"])?;
    let expected_evidence = shape(&expected["evidence"])?;
    let nodes = shape(&observed["graph"]["nodes"])?;
    let edges = shape(&observed["graph"]["edges"])?;
    let evidence = shape(&observed["evidence"])?;
    let id = format!("mig:{path}");
    let expected_migration = expected_nodes
        .into_iter()
        .filter(|node| node["kind"] == "migration")
        .collect::<Vec<_>>();
    let [migration] = expected_migration.as_slice() else {
        return Err("expected exactly one retained SQL migration".into());
    };
    if expected["claims"] != json!([])
        || expected_edges.len() != 1
        || expected_evidence.len() != 1
        || migration["metadata"]["tables"]
            .as_str()
            .is_none_or(str::is_empty)
    {
        return Err("unsupported authored or empty SQL migration".into());
    }
    let observed_migrations = nodes
        .into_iter()
        .filter(|node| node["kind"] == "migration" || node["filePath"] == path)
        .collect::<Vec<_>>();
    let observed_edges = edges
        .into_iter()
        .filter(|edge| edge["from"] == id || edge["to"] == id)
        .collect::<Vec<_>>();
    let observed_evidence = evidence
        .into_iter()
        .filter(|source| source["filePath"] == path)
        .collect::<Vec<_>>();
    if observed_migrations != expected_migration
        || observed_edges != expected_edges
        || observed_evidence != expected_evidence
    {
        return Err("TypeScript analysis SQL facts differ from retained migration".into());
    }
    Ok(())
}

pub fn analysis_input_hash(capture: &Value) -> Result<String, Box<dyn std::error::Error>> {
    let files: Vec<sidecar::SourceInput> = serde_json::from_value(capture["files"].clone())?;
    publication_metadata::hash_analysis_capture(&capture["config"], &files)
}

/// Read-only input digest for the existing v1 SQL inventory. Git and the
/// stored graph must be checked separately. This cannot prepare a publication.
pub fn observe_sql_v1_input_hash(
    root: &Path,
    config: &Value,
    paths: &[String],
) -> Result<String, Box<dyn std::error::Error>> {
    let observation = observe_migration_inputs(root, config)?;
    let files = observation["files"].as_array().ok_or("missing SQL files")?;
    let candidates = observation["candidates"]
        .as_array()
        .ok_or("missing SQL candidates")?;
    if files.len() != paths.len()
        || candidates.len() != paths.len()
        || candidates.iter().zip(paths).any(|(row, path)| {
            row["language"] != "sql"
                || row["selectionDecision"] != "selected"
                || row["relPath"] != *path
        })
    {
        return Err("SQL selection differs from the indexed scope".into());
    }
    analysis_input_hash(&observation)
}

/// Read physical v1 inputs for freshness, including excluded files such as a
/// plan target. No Git baseline or authority to publish follows from this read.
pub fn observe_migration_inputs(
    root: &Path,
    config: &Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    acquire::require_worktree_identity(root)?;
    if config["version"] != 1 || acquire::read_workspace_config(root)? != *config {
        return Err("expected the current v1 configuration and a non-empty SQL scope".into());
    }
    acquire::require_empty_workspace_projection(root, root)?;
    let (files, candidates) = acquire::observe_files(root)?;
    if files.is_empty() || files.iter().any(|file| file["role"] != "migration") {
        return Err("expected a nonempty selection of migrations".into());
    }
    let observation = json!({"config":config,"files":files,"candidates":candidates});
    acquire::revalidate_ordinary_local(root, &observation)?;
    Ok(observation)
}

/// Recover only structural SQL rows from a materialized Git preimage. Never
/// publish an index or claim a compiler observation for this temporary tree.
pub fn migration_preimage(
    root: &Path,
    config: &Value,
) -> Result<Option<Value>, Box<dyn std::error::Error>> {
    if config["version"] != 1
        || config.get("analysisProfile").is_some()
        || config["repositoryRoot"].as_str() != root.to_str()
        || config["exclude"] != json!(["node_modules", "dist", ".semctx", ".git", "coverage"])
        || [".git", ".semctx"].iter().any(|name| {
            !root
                .join(name)
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
    {
        return Ok(None);
    }
    // The legacy SQL inventory refuses any TypeScript source. A mixed base
    // must keep its full discovery, resolution and compiler checks.
    let Ok((files, candidates)) = acquire::observe_files(root) else {
        return Ok(None);
    };
    if files.is_empty() || files.iter().any(|file| file["role"] != "migration") {
        return Ok(None);
    }
    let capture = json!({"config":config,"files":files,"candidates":candidates});
    let projection = analyze(root, &capture, PublicationMode::Ordinary)?;
    let (after, ledger) = acquire::observe_files(root)?;
    acquire::require_empty_workspace_projection(root, root)?;
    if capture["files"].as_array() != Some(&after)
        || capture["candidates"].as_array() != Some(&ledger)
    {
        return Err("materialized SQL inputs changed while computing impact".into());
    }
    Ok(Some(projection.rows))
}

#[derive(Clone, Copy)]
enum PublicationMode<'a> {
    Ordinary,
    LegacyExcludedPythonEdit,
    MarkdownRelations,
    MarkdownRelationsRead,
    Setup,
    AuthoredClean(&'a Value),
}

pub fn capture_for_setup(
    root: &Path,
    expected_policy: Option<&str>,
) -> Result<Value, Box<dyn std::error::Error>> {
    let capture = acquire::capture_for_setup(root, expected_policy)?;
    if expected_policy.is_some() {
        let analyzed = analyze(root, &capture, PublicationMode::Setup)?;
        sidecar::build(serde_json::from_value(analyzed.inputs)?)?;
    }
    Ok(capture)
}

pub fn revalidate_setup_inputs(root: &Path, retained: &Value) -> std::io::Result<()> {
    if !root
        .join(".gitmodules")
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(std::io::Error::other(
            "submodule layout changed before setup publication",
        ));
    }
    acquire::require_empty_workspace_projection(root, root)?;
    let (files, candidates) = acquire::observe_files(root)?;
    if retained["files"].as_array() != Some(&files)
        || retained["candidates"].as_array() != Some(&candidates)
    {
        return Err(std::io::Error::other(
            "setup source inputs changed before scaffold publication",
        ));
    }
    Ok(())
}

pub fn prepare_index(
    root: &Path,
    capture: &Value,
    captured_at: &str,
    tool_version: &str,
) -> Result<PreparedIndex, Box<dyn std::error::Error>> {
    prepare(
        root,
        capture,
        captured_at,
        tool_version,
        if capture["legacyExcludedPythonEdit"] == true {
            PublicationMode::LegacyExcludedPythonEdit
        } else {
            PublicationMode::Ordinary
        },
    )
}

pub fn prepare_clean_markdown_relations(
    root: &Path,
    capture: &Value,
    captured_at: &str,
    tool_version: &str,
) -> Result<PreparedIndex, Box<dyn std::error::Error>> {
    let status: Vec<u8> = serde_json::from_value(capture["gitStatus"].clone())?;
    semctx_index_publication::observe_clean_status(&status)
        .map_err(|_| "Markdown relations require a clean Git worktree")?;
    prepare(
        root,
        capture,
        captured_at,
        tool_version,
        PublicationMode::MarkdownRelations,
    )
}

pub fn reconstruct_markdown_relations_for_verify(
    root: &Path,
    capture: &Value,
    captured_at: &str,
    tool_version: &str,
) -> Result<PreparedIndex, Box<dyn std::error::Error>> {
    prepare(
        root,
        capture,
        captured_at,
        tool_version,
        PublicationMode::MarkdownRelationsRead,
    )
}

pub fn revalidate_markdown_relation_inputs(
    root: &Path,
    capture: &Value,
    prepared: &PreparedIndex,
) -> Result<(), Box<dyn std::error::Error>> {
    let canonical_root = semctx_index_publication::canonical_repository_path(root)?;
    let root = canonical_root.as_path();
    revalidate_setup_inputs(root, capture)?;
    if acquire::read_workspace_config(root)? != capture["config"]
        || semctx_index_publication::observe_empty_model(root)
            .map_err(|_| "unsupported semantic inputs")?
            != prepared.seal["indexedSemanticModelHash"]
    {
        return Err("Markdown relation inputs changed before index publication".into());
    }
    Ok(())
}

pub fn prepare_setup_index(
    root: &Path,
    capture: &Value,
    captured_at: &str,
    tool_version: &str,
) -> Result<PreparedIndex, Box<dyn std::error::Error>> {
    prepare(
        root,
        capture,
        captured_at,
        tool_version,
        PublicationMode::Setup,
    )
}

pub fn reconstruct_authored_clean_index(
    root: &Path,
    capture: &Value,
    captured_at: &str,
    tool_version: &str,
    normalized_model: &Value,
) -> Result<PreparedIndex, Box<dyn std::error::Error>> {
    prepare(
        root,
        capture,
        captured_at,
        tool_version,
        PublicationMode::AuthoredClean(normalized_model),
    )
}

struct Analysis {
    inputs: Value,
    rows: Value,
}

fn analyze(
    root: &Path,
    capture: &Value,
    mode: PublicationMode<'_>,
) -> Result<Analysis, Box<dyn std::error::Error>> {
    acquire::require_empty_workspace_projection(root, root)?;
    let repository_root = capture["config"]["repositoryRoot"]
        .as_str()
        .ok_or("missing repository root")?;
    let leaf = Path::new(repository_root)
        .file_name()
        .and_then(|part| part.to_str())
        .ok_or("invalid repository root")?;
    let files = capture["files"]
        .as_array()
        .ok_or("missing selected files")?;
    if matches!(mode, PublicationMode::LegacyExcludedPythonEdit)
        && (capture["config"]["version"] != 1
            || files.iter().any(|file| {
                file["relPath"]
                    .as_str()
                    .and_then(facts::IndexedLanguage::for_path)
                    != Some(facts::IndexedLanguage::Sql)
            }))
    {
        return Err("excluded Python edits require selected SQL sources under v1".into());
    }
    if matches!(mode, PublicationMode::Setup)
        && !files.iter().any(|file| {
            file["relPath"]
                .as_str()
                .and_then(facts::IndexedLanguage::for_path)
                == Some(facts::IndexedLanguage::Sql)
        })
    {
        return Err("expected at least one migration".into());
    }
    if files.is_empty() {
        return Err("expected at least one selected source".into());
    }
    if matches!(
        mode,
        PublicationMode::MarkdownRelations | PublicationMode::MarkdownRelationsRead
    ) {
        let mut documents = Vec::new();
        let mut migrations = Vec::new();
        let mut paths = Vec::new();
        for file in files {
            let path = file["relPath"].as_str().ok_or("missing source path")?;
            let content = file["content"].as_str().ok_or("missing source content")?;
            paths.push(path);
            match facts::IndexedLanguage::for_path(path) {
                Some(facts::IndexedLanguage::Markdown) => documents.push((path, content)),
                Some(facts::IndexedLanguage::Sql)
                    if matches!(mode, PublicationMode::MarkdownRelations) =>
                {
                    migrations.push(Ok((path, content.to_owned())));
                }
                _ => return Err("unsupported mixed Markdown relation scope".into()),
            }
        }
        if documents.is_empty() {
            return Err("Markdown relation scope requires at least one document".into());
        }
        let mut rows = semctx_markdown_index::project_documents(repository_root, &documents)?;
        let repository = format!("repo:{}", identity::slugify(leaf));
        let mut facts = Vec::new();
        for (path, content) in documents {
            facts.extend(semctx_markdown_index::document_facts(
                path,
                content,
                &repository,
                facts.len() + 1,
            ));
        }
        if !migrations.is_empty() {
            let migration_facts = facts::extract(leaf, migrations).map_err(map_fact_refusal)?;
            let migration_rows = snapshot::assemble(
                repository_root,
                serde_json::from_value(migration_facts.clone())?,
            )?;
            snapshot::merge_disjoint_markdown_rows(&mut rows, &migration_rows)?;
            for migration in migration_facts["facts"]
                .as_array()
                .ok_or("missing migration facts")?
            {
                let mut migration = migration.clone();
                migration["ordinal"] = json!(facts.len() + 1);
                facts.push(migration);
            }
        }
        let mut inputs = capture.clone();
        inputs["paths"] = json!(paths);
        inputs["facts"] = json!(facts);
        inputs["markdownRelations"] = json!(true);
        inputs["workspace"] = json!({
            "schemaVersion":1,"repositoryId":repository,"nodes":[],"edges":[],"candidates":[],"diagnostics":[]
        });
        return Ok(Analysis { inputs, rows });
    }
    let files = files.iter().map(|file| {
        Ok((
            file["relPath"]
                .as_str()
                .ok_or(facts::Refusal::Unsupported)?,
            file["content"]
                .as_str()
                .ok_or(facts::Refusal::Unsupported)?
                .to_owned(),
        ))
    });
    let facts = facts::extract(leaf, files).map_err(map_fact_refusal)?;
    let rows = snapshot::assemble(repository_root, serde_json::from_value(facts.clone())?)?;
    let workspace = json!({
        "schemaVersion": 1, "repositoryId": format!("repo:{}", identity::slugify(leaf)),
        "nodes": [], "edges": [], "candidates": [], "diagnostics": []
    });
    let mut inputs = capture.clone();
    inputs["paths"] = facts["paths"].clone();
    inputs["facts"] = facts["facts"].clone();
    inputs["workspace"] = workspace;
    Ok(Analysis { inputs, rows })
}

pub fn sql_composition_fragment(capture: &Value) -> Result<Value, Box<dyn std::error::Error>> {
    let path = capture["config"]["repositoryRoot"]
        .as_str()
        .ok_or("missing repository root")?;
    let leaf = Path::new(path)
        .file_name()
        .and_then(|part| part.to_str())
        .ok_or("missing repository name")?;
    let files = capture["files"].as_array().ok_or("missing SQL sources")?;
    let mut inputs = capture.clone();
    let facts = facts::extract(
        leaf,
        files.iter().map(|file| {
            Ok((
                file["relPath"]
                    .as_str()
                    .ok_or(facts::Refusal::Unsupported)?,
                file["content"]
                    .as_str()
                    .ok_or(facts::Refusal::Unsupported)?
                    .to_owned(),
            ))
        }),
    )
    .map_err(map_fact_refusal)?;
    let rows = snapshot::assemble(path, serde_json::from_value(facts.clone())?)?;
    inputs["paths"] = facts["paths"].clone();
    inputs["facts"] = facts["facts"].clone();
    let sidecar = sidecar::build(serde_json::from_value(inputs)?)?;
    Ok(json!({"sidecar": sidecar, "rows": rows}))
}

fn map_fact_refusal(error: facts::Refusal) -> String {
    match error {
        facts::Refusal::Conflict(id) => format!("conflicting SQL fact: {id}"),
        facts::Refusal::Unsupported => "unsupported SQL or Markdown files".to_owned(),
        facts::Refusal::File(error) => error.to_string(),
    }
}

fn prepare(
    root: &Path,
    capture: &Value,
    captured_at: &str,
    tool_version: &str,
    mode: PublicationMode<'_>,
) -> Result<PreparedIndex, Box<dyn std::error::Error>> {
    require_no_replacement_refs(root)?;
    let Analysis { mut inputs, rows } = analyze(root, capture, mode)?;
    let git_status: Vec<u8> = serde_json::from_value(capture["gitStatus"].clone())?;
    let tracked_patch: Vec<u8> = serde_json::from_value(capture["trackedPatch"].clone())?;
    let observation = match mode {
        PublicationMode::LegacyExcludedPythonEdit => {
            semctx_index_publication::observe_legacy_excluded_python_edit(
                root,
                &git_status,
                &tracked_patch,
            )
        }
        PublicationMode::Ordinary
        | PublicationMode::MarkdownRelations
        | PublicationMode::AuthoredClean(_) => {
            observe_markdown_publication_git(root, &git_status, &tracked_patch, |path, object| {
                acquire::read_ordinary_markdown_base(root, path, object)
            })
        }
        PublicationMode::MarkdownRelationsRead => {
            observe_markdown_publication_git(root, &git_status, &tracked_patch, |_, object| {
                acquire::read_markdown_relation_base(root, object)
            })
        }
        PublicationMode::Setup => observe_setup_publication_git(root, &git_status, &tracked_patch),
    }
    .map_err(|_| "unsupported Git status")?;
    let repository_identity = capture["repositoryIdentity"]
        .as_str()
        .ok_or("missing repository identity")?;
    inputs["rows"] = rows.clone();
    inputs["capturedAt"] = json!(captured_at);
    inputs["headCommit"] = json!(observation.head_commit);
    let generated = publication_metadata::build(serde_json::from_value(inputs)?)?;
    let input = PublicationInput {
        captured_at: captured_at.to_owned(),
        repository_identity: repository_identity.to_owned(),
        git_status,
        repository_graph_hash: string_field(&generated, "repositoryGraphHash")?,
        analysis_input_hash: string_field(&generated, "analysisInputHash")?,
        tracked_patch,
        plane_a_index_snapshot_hash: string_field(&generated, "planeAIndexSnapshotHash")?,
        store_schema_version: semctx_index_write::SCHEMA_VERSION.parse()?,
        tool_version: tool_version.to_owned(),
        attestation_absent: true,
    };
    let publication = match mode {
        PublicationMode::LegacyExcludedPythonEdit => {
            semctx_index_publication::prepare_legacy_excluded_python_publication(root, input)
        }
        PublicationMode::Ordinary | PublicationMode::MarkdownRelations => {
            prepare_markdown_publication(root, input, |path, object| {
                acquire::read_ordinary_markdown_base(root, path, object)
            })
        }
        PublicationMode::MarkdownRelationsRead => {
            prepare_markdown_publication(root, input, |_, object| {
                acquire::read_markdown_relation_base(root, object)
            })
        }
        PublicationMode::Setup => prepare_setup_publication(root, input),
        PublicationMode::AuthoredClean(normalized_model) => {
            semctx_index_publication::reconstruct_authored_clean_binding(
                root,
                input,
                normalized_model,
            )
        }
    }
    .map_err(|_| "unsupported index publication inputs")?;
    let mut metadata: BTreeMap<String, String> =
        serde_json::from_value(generated["metadata"].clone())?;
    metadata.extend(publication.metadata);
    Ok(PreparedIndex {
        rows,
        metadata,
        seal: publication.seal,
    })
}

fn string_field(value: &Value, key: &str) -> Result<String, Box<dyn std::error::Error>> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("missing {key}").into())
}
