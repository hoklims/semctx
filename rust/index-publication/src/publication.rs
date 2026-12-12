use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use semctx_canonical::canonical_json;
use semctx_observed_diff::observed_index_from_patch;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    IndexedInputs, ObservedInputs, SealError, SealInput, assemble_seal, hexadecimal,
    observe_legacy_excluded_python_edit, observe_markdown_publication_git, observe_publication_git,
    observe_setup_publication_git,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationInput {
    pub captured_at: String,
    pub repository_identity: String,
    pub git_status: Vec<u8>,
    pub repository_graph_hash: String,
    pub analysis_input_hash: String,
    pub tracked_patch: Vec<u8>,
    pub plane_a_index_snapshot_hash: String,
    pub store_schema_version: u64,
    pub tool_version: String,
    pub attestation_absent: bool,
}

pub struct Publication {
    pub metadata: BTreeMap<String, String>,
    pub seal: Value,
}

pub struct PublicationGit {
    pub head_commit: String,
    pub working_diff_hash: String,
}

pub fn canonical_repository_path(root: &Path) -> io::Result<PathBuf> {
    let path = fs::canonicalize(root)?;
    #[cfg(windows)]
    return ordinary_windows_path(path);
    #[cfg(not(windows))]
    Ok(path)
}

#[cfg(windows)]
fn ordinary_windows_path(path: PathBuf) -> io::Result<PathBuf> {
    use std::path::{Component, Prefix};

    let invalid_path = || io::Error::other("expected an ordinary local repository path");
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(invalid_path());
    };
    let drive = match prefix.kind() {
        Prefix::Disk(_) => return Ok(path),
        Prefix::VerbatimDisk(drive) => drive,
        _ => return Err(invalid_path()),
    };
    if components.next() != Some(Component::RootDir) {
        return Err(invalid_path());
    }
    let mut ordinary = PathBuf::from(format!("{}:\\", char::from(drive)));
    for component in components {
        let Component::Normal(name) = component else {
            return Err(invalid_path());
        };
        ordinary.push(name);
    }
    if fs::canonicalize(&ordinary)? != path {
        return Err(invalid_path());
    }
    Ok(ordinary)
}

pub fn observe_empty_model(root: &Path) -> Result<String, SealError> {
    crate::semantic_inputs::require_empty_semantic_inputs(&root.join(".semctx"))?;
    domain_hash(
        "semantic-model",
        &json!({ "nodes": [], "changes": [], "refinementRelations": [] }),
    )
}

pub fn observe_clean_status(bytes: &[u8]) -> Result<&str, SealError> {
    let (head, mut records) = status_entries(bytes)?;
    if records.next().is_some() {
        return Err(SealError::UnsupportedEvidence);
    }
    Ok(head)
}

pub(crate) fn status_entries(bytes: &[u8]) -> Result<(&str, std::str::Split<'_, char>), SealError> {
    let output = std::str::from_utf8(bytes).map_err(|_| SealError::UnsupportedEvidence)?;
    let records = output
        .strip_suffix('\0')
        .ok_or(SealError::UnsupportedEvidence)?;
    let mut fields = records.split('\0');
    let head = fields
        .next()
        .and_then(|field| field.strip_prefix("# branch.oid "))
        .filter(|oid| matches!(oid.len(), 40 | 64) && hexadecimal(oid))
        .ok_or(SealError::UnsupportedEvidence)?;
    if !header(fields.next(), "# branch.head ") {
        return Err(SealError::UnsupportedEvidence);
    }
    if header(fields.clone().next(), "# branch.upstream ") {
        fields.next();
        if !header(fields.next(), "# branch.ab ") {
            return Err(SealError::UnsupportedEvidence);
        }
    }
    Ok((head, fields))
}

fn header(value: Option<&str>, prefix: &str) -> bool {
    value
        .and_then(|field| field.strip_prefix(prefix))
        .is_some_and(|body| !body.is_empty())
}

pub(crate) fn domain_hash(domain: &str, value: &Value) -> Result<String, SealError> {
    let serialized = canonical_json(value).map_err(SealError::Canonical)?;
    Ok(hash_bytes(domain, serialized.as_bytes()))
}

pub(crate) fn hash_bytes(domain: &str, bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(format!("semctx:{domain}:v1\0"));
    hash.update(bytes);
    format!("sha256:{:x}", hash.finalize())
}

pub fn prepare_publication(root: &Path, input: PublicationInput) -> Result<Publication, SealError> {
    prepare(root, input, observe_publication_git, observe_empty_model)
}

pub fn prepare_markdown_publication(
    root: &Path,
    input: PublicationInput,
    read_ordinary_markdown_base: impl FnMut(&str, &str) -> Option<Vec<u8>>,
) -> Result<Publication, SealError> {
    prepare(
        root,
        input,
        |root, status, diff| {
            observe_markdown_publication_git(root, status, diff, read_ordinary_markdown_base)
        },
        observe_empty_model,
    )
}

pub fn prepare_legacy_excluded_python_publication(
    root: &Path,
    input: PublicationInput,
) -> Result<Publication, SealError> {
    prepare(
        root,
        input,
        observe_legacy_excluded_python_edit,
        observe_empty_model,
    )
}

pub fn prepare_setup_publication(
    root: &Path,
    input: PublicationInput,
) -> Result<Publication, SealError> {
    prepare(
        root,
        input,
        observe_setup_publication_git,
        observe_empty_model,
    )
}

pub fn reconstruct_authored_clean_binding(
    root: &Path,
    input: PublicationInput,
    normalized_model: &Value,
) -> Result<Publication, SealError> {
    if !input.tracked_patch.is_empty() || observe_clean_status(&input.git_status).is_err() {
        return Err(SealError::UnsupportedEvidence);
    }
    prepare(root, input, observe_publication_git, |_| {
        domain_hash("semantic-model", normalized_model)
    })
}

pub fn reconstruct_python_replacement_binding(
    root: &Path,
    input: PublicationInput,
    source_digests: &BTreeMap<&str, &str>,
) -> Result<Publication, SealError> {
    prepare(
        root,
        input,
        |root, status, diff| {
            super::working_diff::observe_python_replacement_git(root, status, diff, source_digests)
        },
        observe_empty_model,
    )
}

fn prepare(
    root: &Path,
    input: PublicationInput,
    observe: impl FnOnce(&Path, &[u8], &[u8]) -> Result<PublicationGit, SealError>,
    model_hash: impl FnOnce(&Path) -> Result<String, SealError>,
) -> Result<Publication, SealError> {
    let PublicationInput {
        captured_at,
        repository_identity,
        git_status,
        repository_graph_hash,
        analysis_input_hash,
        tracked_patch,
        plane_a_index_snapshot_hash,
        store_schema_version,
        tool_version,
        attestation_absent,
    } = input;
    if repository_identity.is_empty() || !attestation_absent {
        return Err(SealError::UnsupportedEvidence);
    }
    let canonical_root =
        canonical_repository_path(root).map_err(|_| SealError::UnsupportedEvidence)?;
    if !fs::symlink_metadata(canonical_root.join(".git")).is_ok_and(|entry| entry.is_dir())
        || !fs::symlink_metadata(canonical_root.join(".gitmodules"))
            .is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        return Err(SealError::UnsupportedEvidence);
    }
    let PublicationGit {
        head_commit,
        working_diff_hash,
    } = observe(&canonical_root, &git_status, &tracked_patch)?;
    let semantic_model_hash = model_hash(&canonical_root)?;
    let repository_root = canonical_root
        .to_str()
        .ok_or(SealError::UnsupportedEvidence)?
        .replace('\\', "/");
    prepare_control_publication(
        &repository_identity,
        captured_at,
        ObservedInputs {
            repository_root,
            head_commit: Some(head_commit),
            repository_graph_hash,
            semantic_model_hash,
            analysis_input_hash,
            working_diff_hash: Some(working_diff_hash),
            plane_a_index_snapshot_hash,
            store_schema_version,
            tool_version,
        },
        None,
        &tracked_patch,
    )
}

pub fn prepare_control_publication(
    repository_identity: &str,
    captured_at: String,
    inputs: ObservedInputs,
    attestation_set_hash: Option<String>,
    tracked_patch: &[u8],
) -> Result<Publication, SealError> {
    if repository_identity.is_empty() {
        return Err(SealError::UnsupportedEvidence);
    }
    let observed_index = observed_index_from_patch(
        repository_identity,
        inputs.working_diff_hash.as_deref(),
        tracked_patch,
    )
    .map_err(|_| SealError::UnsupportedEvidence)?;
    let observed_hunk_index_hash = observed_index["indexHash"]
        .as_str()
        .ok_or(SealError::UnsupportedEvidence)?
        .to_owned();
    let control = json!({
        "schemaVersion": 2,
        "capturedAt": captured_at,
        "repositoryRoot": inputs.repository_root,
        "headCommit": inputs.head_commit,
        "repositoryGraphHash": inputs.repository_graph_hash,
        "semanticModelHash": inputs.semantic_model_hash,
        "analysisInputHash": inputs.analysis_input_hash,
        "workingDiffHash": inputs.working_diff_hash,
        "storeSchemaVersion": inputs.store_schema_version,
        "toolVersion": inputs.tool_version,
        "observedHunkIndexHash": observed_hunk_index_hash,
        "attestationSetHash": attestation_set_hash,
        "planeAIndexSnapshotHash": inputs.plane_a_index_snapshot_hash,
    });
    let seal = assemble_seal(&SealInput {
        current: inputs.clone(),
        indexed: IndexedInputs {
            schema_version: 2,
            captured_at,
            observed_hunk_index_hash,
            attestation_set_hash,
            inputs,
        },
    })?;
    let metadata = BTreeMap::from([
        ("control_index_snapshot_v1".to_owned(), control.to_string()),
        (
            "control_observed_hunks_v1".to_owned(),
            observed_index.to_string(),
        ),
    ]);
    Ok(Publication { metadata, seal })
}
