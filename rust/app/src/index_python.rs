use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use semctx_index_publication::{
    PublicationInput, observe_clean_status, observe_empty_model, prepare_plane_a,
    prepare_publication, reconstruct_python_replacement_binding,
};
use semctx_index_write::{
    FirstIndexWorkspace, IndexGeneration, IndexSnapshot, SCHEMA_VERSION, capture_index_generation,
};
use semctx_python_extract::python_index_inputs;
use semctx_sql_index::PreparedIndex;
use semctx_verification_state_native::{capture_clean_git_state, capture_dirty_git_observation};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const FORMAT: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

const FIRST_INDEX_LAYOUT_REFUSAL: &str =
    "first Python index requires workspace containing only config.json";

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn capture_recovery_git(root: &Path) -> Result<(Value, Vec<u8>), std::io::Error> {
    use semctx_verification_state_native::{
        capture_recordable_git_observation, capture_staged_git_observation,
    };
    capture_recordable_git_observation(root).or_else(|error| {
        let staged = capture_staged_git_observation(root)?;
        if staged.1.is_empty() || staged.0["indexStateHash"] == staged.0["headTreeHash"] {
            return Err(error);
        }
        Ok(staged)
    })
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
pub(crate) fn capture_recovery_git(root: &Path) -> Result<(Value, Vec<u8>), std::io::Error> {
    semctx_verification_state_native::capture_recordable_git_observation(root)
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn require_previous_clean_index(
    root: &Path,
    prior: &semctx_verification_state_native::PriorBaseline,
    before: &(Value, Vec<u8>),
    replacement: &IndexReplacement,
) -> Result<(), Box<dyn Error>> {
    use semctx_canonical::digest_canonical;
    use semctx_verification_state_native::reconstruct_clean_parent_git_state;
    let state: Value = serde_json::from_slice(prior.bytes())?;
    let old = state["headCommit"].as_str().ok_or("prior HEAD missing")?;
    let head = before.0["headCommit"]
        .as_str()
        .ok_or("current HEAD missing")?;
    if old == head {
        return Err(FIRST_INDEX_LAYOUT_REFUSAL.into());
    }
    let historical = match reconstruct_clean_parent_git_state(root, head, old) {
        Ok(state) => state,
        Err(error) if error.kind() == ErrorKind::InvalidInput => {
            return Err("Python recovery requires the recorded immediate single parent".into());
        }
        Err(error) => return Err(error.into()),
    };
    let expected_fields = historical
        .as_object()
        .ok_or("invalid reconstructed clean parent state")?;
    if expected_fields
        .iter()
        .any(|(field, value)| state[field] != *value)
        || state["contentStateHash"] == before.0["contentStateHash"]
        || state["repositoryStateHash"] == before.0["repositoryStateHash"]
    {
        return Err("prior Python baseline does not bind the clean parent".into());
    }
    let index = replacement.prior.metadata();
    let control: semctx_index_publication::IndexedInputs = serde_json::from_str(
        index
            .get("control_index_snapshot_v1")
            .ok_or("missing prior control index")?,
    )?;
    let plane: Value = serde_json::from_str(
        index
            .get("plane_a_index_snapshot_v1")
            .ok_or("missing prior Plane A snapshot")?,
    )?;
    let rows = replacement.prior.raw_repository_rows()?;
    let prior_snapshot = semctx_index_snapshot::IndexHealthSnapshot {
        plane_a_index_snapshot: index.get("plane_a_index_snapshot_v1").cloned(),
        control_index_snapshot: index.get("control_index_snapshot_v1").cloned(),
        unresolved_reference_index: index.get("plane_a_unresolved_reference_index_v1").cloned(),
        observed_hunk_index: index.get("control_observed_hunks_v1").cloned(),
        attestation_index: None,
        schema_version: index.get("schema_version").cloned(),
        nodes: rows.nodes,
        edges: rows.edges,
        evidence: rows.evidence,
        claims: rows.claims,
    };
    let prior_facts = semctx_index_snapshot::decode_index_facts(prior_snapshot)?;
    let graph_hash = semctx_index_publication::repository_facts_hash(&prior_facts)?;
    let same_empty_scope = |key| -> Result<bool, Box<dyn Error>> {
        let old: Value =
            serde_json::from_str(index.get(key).ok_or("missing prior index metadata")?)?;
        let current: Value = serde_json::from_str(
            replacement
                .snapshot
                .metadata
                .get(key)
                .ok_or("missing rebuilt index metadata")?,
        )?;
        Ok(old == current)
    };
    let prior_ledger = plane["sidecar"]["discoveryLedger"]
        .as_array()
        .ok_or("invalid prior discovery ledger")?;
    let fresh = &replacement.report["freshnessSeal"];
    let sidecar = &replacement.observed.analyzed["sidecar"];
    if index.get("indexed_commit").map(String::as_str) != Some(old)
        || index.get("indexed_at") != Some(&control.captured_at)
        || index.get("indexed_repository_graph_hash") != Some(&graph_hash)
        || graph_hash != control.inputs.repository_graph_hash
        || plane["repositoryGraphHash"] != graph_hash
        || !same_empty_scope("control_observed_hunks_v1")?
        || !same_empty_scope("plane_a_unresolved_reference_index_v1")?
        || plane["sidecar"]["producerConfigurationDigest"] != sidecar["producerConfigurationDigest"]
        || plane["sidecar"]["factSchemaDigest"] != sidecar["factSchemaDigest"]
        || control.schema_version != 2
        || control.attestation_set_hash.is_some()
        || control.inputs.head_commit.as_deref() != Some(old)
        || control.inputs.repository_root != fresh["repositoryRoot"]
        || control.inputs.working_diff_hash.as_deref() != fresh["workingDiffHash"].as_str()
        || control.inputs.tool_version != fresh["toolVersion"]
        || digest_canonical(&plane)? != control.inputs.plane_a_index_snapshot_hash
        || prior_ledger.iter().any(|row| {
            row["selectionDecision"] == "selected" && row["scope"]["language"] != "python"
        })
    {
        return Err("prior index is outside the clean Python recovery scope".into());
    }
    let patch = git_bytes(
        root,
        &[
            "diff",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            old,
            head,
            "--",
        ],
    )?;
    let paths = semctx_verify_diff::legacy_changed_files(&patch)?;
    if paths.is_empty()
        || paths.iter().any(|path| {
            !path.ends_with(".py")
                || !prior_ledger.iter().any(|row| {
                    row["selectionDecision"] == "selected"
                        && row["scope"]["selectedPaths"] == json!([path])
                        && row["selectedProducer"]["identity"]
                            == "@semantic-context/python-analyzer"
                })
        })
    {
        return Err("Python recovery requires insertions to existing selected Python files".into());
    }
    semctx_verify_diff::compute_verified_python_diff(
        &patch,
        &replacement.observed.analyzed["rows"],
        &replacement.observed.configuration()?,
        &[],
    )?;
    Ok(())
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn require_clean_preimage_index(
    root: &Path,
    prior: &semctx_verification_state_native::PriorBaseline,
    candidate: &IndexReplacement,
) -> Result<(), Box<dyn Error>> {
    require_workspace_preimage_index(
        root,
        prior,
        candidate,
        WorkspaceRebuildBaseline::HistoricalPass,
    )
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
#[derive(Clone, Copy)]
pub(crate) enum WorkspaceRebuildBaseline {
    HistoricalPass,
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    CurrentBlock,
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn require_workspace_preimage_index(
    root: &Path,
    prior: &semctx_verification_state_native::PriorBaseline,
    candidate: &IndexReplacement,
    prior_kind: WorkspaceRebuildBaseline,
) -> Result<(), Box<dyn Error>> {
    let tool_version = candidate.report["freshnessSeal"]["toolVersion"]
        .as_str()
        .ok_or("missing tool version")?;
    validate_clean_preimage_for(
        root,
        prior,
        &candidate.observed,
        &candidate.prior,
        tool_version,
        prior_kind,
    )?;
    let replacement = candidate
        .observed
        .replacement
        .as_ref()
        .ok_or("missing observed Python replacement")?;
    let config = candidate.observed.configuration()?;
    let rows = &candidate.observed.analyzed["rows"];
    let computed = if candidate.observed.scope.is_workspace() {
        let paths = semctx_verify_diff::legacy_changed_files(&replacement.patch)?;
        let head = candidate.observed.git["headCommit"]
            .as_str()
            .ok_or("missing HEAD")?;
        let co_changes = crate::index_v2_shared::strict_co_changes(root, &paths, head)
            .ok_or("cannot observe change history")?;
        semctx_verify_diff::compute_verified_python_workspace_replacement(
            &replacement.patch,
            rows,
            &config,
            &co_changes,
        )?
    } else {
        semctx_verify_diff::compute_recovered_python_replacements(
            &replacement.patch,
            rows,
            &config,
            &[],
        )?
    };
    if computed.report["verdict"] != "WARN" {
        return Err("unexpected Python replacement verification scope".into());
    }
    Ok(())
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
pub(crate) fn validate_clean_preimage(
    root: &Path,
    prior: &semctx_verification_state_native::PriorBaseline,
    observed: &InputObservation,
    generation: &IndexGeneration,
    tool_version: &str,
) -> Result<Value, Box<dyn Error>> {
    validate_clean_preimage_for(
        root,
        prior,
        observed,
        generation,
        tool_version,
        WorkspaceRebuildBaseline::HistoricalPass,
    )
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn validate_clean_preimage_for(
    root: &Path,
    prior: &semctx_verification_state_native::PriorBaseline,
    observed: &InputObservation,
    generation: &IndexGeneration,
    tool_version: &str,
    prior_kind: WorkspaceRebuildBaseline,
) -> Result<Value, Box<dyn Error>> {
    use semctx_python_extract::reconstruct_python_index_inputs;
    use semctx_verification_state_native::reconstruct_checked_out_clean_git_state;

    let historical = reconstruct_checked_out_clean_git_state(root)?;
    let state: Value = serde_json::from_slice(prior.bytes())?;
    if historical["headCommit"] != observed.git["headCommit"]
        || historical["contentStateHash"] == observed.git["contentStateHash"]
        || historical["repositoryStateHash"] == observed.git["repositoryStateHash"]
    {
        return Err("prior Python baseline does not bind the clean checked-out HEAD".into());
    }
    match prior_kind {
        WorkspaceRebuildBaseline::HistoricalPass => {
            if state["verdict"] != "PASS"
                || historical
                    .as_object()
                    .ok_or("invalid reconstructed current HEAD")?
                    .iter()
                    .any(|(key, value)| state[key] != *value)
            {
                return Err(
                    "prior Python baseline does not bind the clean checked-out HEAD".into(),
                );
            }
        }
        #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
        WorkspaceRebuildBaseline::CurrentBlock => {
            if !observed.scope.is_workspace() || state["verdict"] != "BLOCK" {
                return Err(
                    "expected a current BLOCK against a prior Python workspace generation".into(),
                );
            }
        }
    }
    let replacement = observed
        .replacement
        .as_ref()
        .ok_or("missing observed Python replacement")?;
    let head = historical["headCommit"]
        .as_str()
        .ok_or("missing checked-out HEAD")?;
    let committed_sources = replacement
        .paths
        .iter()
        .map(|path| {
            let revision = format!("{head}:{path}");
            let object = git_bytes(root, &["rev-parse", "--verify", &revision])?;
            let object = std::str::from_utf8(&object)?.trim_end_matches(['\r', '\n']);
            let bytes = semctx_git_observation::read_local_git_blob(root, object, 1024 * 1024 + 1)?;
            Ok((path.clone(), String::from_utf8(bytes)?))
        })
        .collect::<Result<BTreeMap<_, _>, Box<dyn Error>>>()?;
    let old_sources = match observed.scope {
        #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
        InputScope::WorkspaceWithDocsLinks => {
            return Err("tracked docs links are outside Python replacement scope".into());
        }
        InputScope::Strict => reconstruct_python_index_inputs(root, &committed_sources)?,
        #[cfg(all(
            feature = "python-index-workspace-first-probe",
            any(
                unix,
                all(
                    windows,
                    feature = "native-only",
                    feature = "python-index-windows-first-record-proof"
                )
            )
        ))]
        InputScope::Workspace => {
            if committed_sources.len() != 1 {
                return Err("expected one committed workspace Python source".into());
            }
            let (path, contents) = committed_sources
                .first_key_value()
                .ok_or("missing committed source")?;
            let sources =
                semctx_python_extract::reconstruct_python_workspace_ledger(root, path, contents)?;
            let sources = workspace_input(sources);
            bound_claimless_inputs(root, head, &sources, observed.scope, &[])?;
            sources
        }
    };
    let indexed: semctx_index_publication::IndexedInputs = serde_json::from_str(
        generation
            .metadata()
            .get("control_index_snapshot_v1")
            .ok_or("missing prior control index")?,
    )?;
    let status = observed
        .status
        .split_inclusive(|byte| *byte == 0)
        .filter(|entry| entry.starts_with(b"# "))
        .flatten()
        .copied()
        .collect::<Vec<_>>();
    let old = build_observed_index(
        root,
        &indexed.captured_at,
        tool_version,
        head,
        &status,
        &old_sources,
        None,
    )?;
    #[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
    if observed.scope.is_workspace() {
        let rows = validate_workspace_generation(
            generation.metadata(),
            generation.raw_repository_rows()?,
            &old,
        )?;
        if check_workspace_generation(root, &old)? != rows {
            return Err("clean Python workspace index changed before replacement".into());
        }
        #[cfg(feature = "python-workspace-unflagged-preview")]
        if matches!(prior_kind, WorkspaceRebuildBaseline::CurrentBlock) {
            let verification = compute_workspace_stale_block(
                root,
                observed,
                &rows,
                crate::index_v2_shared::STALE_BASELINE_UNKNOWN,
            )?;
            let current = &observed.git;
            let input = json!({
                "before": current, "after": current, "analyzedSourceHash": current["analyzedSourceHash"],
                "verdict": verification.report["verdict"], "recordedAt": state["recordedAt"],
            });
            if semctx_verification_state_native::verification_state_bytes(&input.to_string())?
                != prior.bytes()
            {
                return Err("current BLOCK differs from verification of the prior Python workspace generation".into());
            }
            return Ok(rows);
        }
        let verification = semctx_verify_diff::compute_verified_python_diff(
            &[],
            &rows,
            &observed.configuration()?,
            &[],
        )?;
        let input = json!({
            "before": historical, "after": historical, "analyzedSourceHash": historical["analyzedSourceHash"],
            "verdict": verification.report["verdict"], "recordedAt": indexed.captured_at,
        });
        if semctx_verification_state_native::verification_state_bytes(&input.to_string())?
            != prior.bytes()
        {
            return Err(
                "prior Python workspace baseline differs from its clean verification".into(),
            );
        }
        return Ok(rows);
    }
    validate_bound_generation(generation, &old)
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
pub(crate) fn validate_bound_generation(
    generation: &IndexGeneration,
    expected: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let persisted = generation.metadata();
    for (key, expected) in &expected.metadata {
        let actual = persisted.get(key).ok_or("missing prior Python metadata")?;
        let matches = if key.ends_with("_v1") {
            serde_json::from_str::<Value>(actual)? == serde_json::from_str::<Value>(expected)?
        } else {
            actual == expected
        };
        if !matches {
            return Err(format!("prior Python metadata differs from the clean HEAD: {key}").into());
        }
    }
    validate_generation_rows(generation.raw_repository_rows()?, expected)
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
pub(crate) fn check_workspace_generation(
    root: &Path,
    expected: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    check_workspace_generation_during(root, expected, || Ok(()))
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
pub(crate) fn check_workspace_generation_during(
    root: &Path,
    expected: &PreparedIndex,
    during: impl FnOnce() -> Result<(), Box<dyn Error>>,
) -> Result<Value, Box<dyn Error>> {
    semctx_index_snapshot::read_immutable_checkpointed_index(root, |connection| {
        let (metadata, raw) = semctx_index_write::read_checkpointed_generation(connection)?;
        let rows = validate_workspace_generation(&metadata, raw, expected)?;
        during()?;
        Ok(rows)
    })
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) fn check_held_windows_workspace_generation(
    root: &Path,
    expected: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let (metadata, raw) = semctx_index_snapshot::read_held_immutable_index(
        root,
        semctx_index_write::read_checkpointed_generation,
    )?;
    validate_workspace_generation(&metadata, raw, expected)
}

#[cfg(any(
    all(unix, feature = "python-index-workspace-first-probe"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    )
))]
pub(crate) fn validate_workspace_generation(
    metadata: &BTreeMap<String, String>,
    raw: semctx_index_write::IndexRows,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let mut expected = prepared.metadata.clone();
    expected.insert("schema_version".into(), SCHEMA_VERSION.into());
    for (field, key) in [("nodes", "node_count"), ("edges", "edge_count")] {
        let count = prepared.rows["graph"][field]
            .as_array()
            .ok_or("prepared Python workspace graph is missing rows")?
            .len();
        expected.insert(key.into(), count.to_string());
    }
    if expected.len() != 10 || metadata != &expected {
        return Err("Python workspace index metadata differs from its verified generation".into());
    }
    validate_generation_rows(raw, prepared)
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn validate_generation_rows(
    raw: semctx_index_write::IndexRows,
    expected: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let found = semctx_index_snapshot::decode_index_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )?;
    if expected.seal["repositoryGraphHash"]
        != semctx_index_publication::repository_facts_hash(&found)?
    {
        return Err("prior Python facts differ from the clean HEAD".into());
    }
    Ok(found)
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StalePythonSource {
    Unstaged,
    Staged,
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
pub(crate) fn verify_stale_clean_preimage(
    root: &Path,
    version: &str,
    source: StalePythonSource,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn Error>> {
    verify_stale_clean_preimage_before_final_check(root, version, source, || Ok(()))
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
pub(crate) fn verify_stale_clean_preimage_before_final_check(
    root: &Path,
    version: &str,
    source: StalePythonSource,
    before_final_check: impl FnOnce() -> std::io::Result<()>,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn Error>> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let anchor = FirstIndexWorkspace::from_root(&root)?;
    let root = anchor.root_path();
    let before = match source {
        StalePythonSource::Unstaged => capture_dirty_git_observation(root)?,
        StalePythonSource::Staged => {
            semctx_verification_state_native::capture_staged_git_observation(root)?
        }
    };
    if (source == StalePythonSource::Staged)
        != (before.0["indexStateHash"] != before.0["headTreeHash"])
    {
        return Err("Python replacement does not match the requested Git source".into());
    }
    let hunks = semctx_verify_diff::legacy_modified_hunks(&before.1)?;
    let paths = semctx_verify_diff::python_replacement_paths(
        &hunks,
        semctx_verify_diff::PythonReplacementScope::SingleHunk,
    )?;
    let full_patch = tracked_patch(root)?;
    if semctx_verify_diff::legacy_changed_files(&full_patch)? != paths {
        return Err("different Python patch scopes".into());
    }
    if source == StalePythonSource::Staged
        && git_bytes(
            root,
            &[
                "--no-optional-locks",
                "diff",
                "--cached",
                "--binary",
                "--full-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "HEAD",
                "--",
                ".",
            ],
        )? != full_patch
    {
        return Err("staged Python patch differs from the working tree".into());
    }
    let status = git_status(root)?;
    let prior = semctx_verification_state_native::capture_baseline(root)?;
    let database = semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("existing Python index is unavailable: {error:?}"))?;
    let generation = capture_index_generation(&database)?;
    let replacement = PythonReplacement {
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        patch: before.1.clone(),
        full_patch,
        staged_subset: None,
    };
    let analyzed = python_index_inputs(root)?;
    let head = before.0["headCommit"]
        .as_str()
        .ok_or("missing Git HEAD")?
        .to_owned();
    bound_claimless_inputs(
        root,
        &head,
        &analyzed,
        InputScope::Strict,
        &replacement.paths,
    )?;
    let semantic = observe_empty_model(root).map_err(|_| "expected empty semantic inputs")?;
    let observed = InputObservation {
        git: before.0,
        status,
        analyzed,
        semantic,
        local_exclude: None,
        scope: InputScope::Strict,
        replacement: Some(replacement),
    };
    let rows = validate_clean_preimage(root, &prior, &observed, &generation, version)?;
    let co_changes = crate::index_v2_shared::strict_co_changes(
        root,
        &paths
            .iter()
            .map(|path| (*path).to_owned())
            .collect::<Vec<_>>(),
        &head,
    )
    .ok_or("cannot observe change history")?;
    let report = semctx_verify_diff::compute_stale_python_replacement(
        &before.1,
        &rows,
        &observed.configuration()?,
        &co_changes,
        crate::index_v2_shared::STALE_BASELINE_UNKNOWN,
    )?;
    if validate_clean_preimage(root, &prior, &observed, &generation, version)? != rows {
        return Err("clean Python preimage changed during verification".into());
    }
    before_final_check()?;
    observed.revalidate(root)?;
    let final_database = semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("final Python index is unavailable: {error:?}"))?;
    let current = capture_index_generation(&final_database)?;
    let raw = current.raw_repository_rows()?;
    let current_rows = semctx_index_snapshot::decode_index_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )?;
    if final_database != database
        || current.metadata() != generation.metadata()
        || current_rows != rows
        || semctx_verification_state_native::capture_baseline(root)?.bytes() != prior.bytes()
    {
        return Err("stale Python generation changed during verification".into());
    }
    Ok(report)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_stale_python_workspace(
    anchor: &FirstIndexWorkspace,
    tool_version: &str,
    prior: &semctx_verification_state_native::PriorBaseline,
) -> Result<(crate::index_read::baseline::RecordedPythonWorkspace, Value), Box<dyn Error>> {
    let root = anchor.root_path();
    anchor.current_workspace()?;
    let record = semctx_index_snapshot::read_immutable_checkpointed_index(root, |database| {
        let generation = semctx_index_write::read_checkpointed_generation_for_replace(database)?;
        let indexed: semctx_index_publication::IndexedInputs = serde_json::from_str(
            generation
                .metadata()
                .get("control_index_snapshot_v1")
                .ok_or("missing prior control index")?,
        )?;
        let (current, observed) =
            reconstruct_workspace_replacement(root, &indexed.captured_at, tool_version)?;
        let state: Value = serde_json::from_slice(prior.bytes())?;
        let prior_kind = if state["verdict"] == "BLOCK" {
            WorkspaceRebuildBaseline::CurrentBlock
        } else {
            WorkspaceRebuildBaseline::HistoricalPass
        };
        let validate = || {
            validate_clean_preimage_for(
                root,
                prior,
                &observed,
                &generation,
                tool_version,
                prior_kind,
            )
        };
        let rows = validate()?;
        let (status, diagnostic) = match prior_kind {
            WorkspaceRebuildBaseline::HistoricalPass => (
                crate::index_v2_shared::stale_baseline_status(),
                crate::index_v2_shared::STALE_BASELINE_UNKNOWN.to_owned(),
            ),
            WorkspaceRebuildBaseline::CurrentBlock => {
                current_block_workspace_status(indexed, &current, &rows)?
            }
        };
        let plane = serde_json::from_str(
            generation
                .metadata()
                .get("plane_a_index_snapshot_v1")
                .ok_or("missing verified Python Plane A snapshot")?,
        )?;
        let verification = compute_workspace_stale_block(root, &observed, &rows, &diagnostic)?;
        observed.revalidate(root)?;
        if validate()? != rows {
            return Err("stale Python workspace index changed during verification".into());
        }
        prior.revalidate(root)?;
        observed.revalidate_local(root)?;
        Ok((
            crate::index_read::baseline::RecordedPythonWorkspace {
                status,
                plane,
                verification,
            },
            observed.git,
        ))
    })?;
    prior.revalidate(root)?;
    anchor.current_workspace()?;
    Ok(record)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
fn current_block_workspace_status(
    indexed: semctx_index_publication::IndexedInputs,
    current: &PreparedIndex,
    verified_rows: &Value,
) -> Result<(Value, String), Box<dyn Error>> {
    use semctx_index_publication::{
        IndexedInputs, SealInput, assemble_seal, repository_facts_hash,
    };

    let reconstructed: IndexedInputs = serde_json::from_str(
        current
            .metadata
            .get("control_index_snapshot_v1")
            .ok_or("missing current Python control observation")?,
    )?;
    let mut inputs = reconstructed.inputs;
    inputs.repository_graph_hash = repository_facts_hash(verified_rows)?;
    inputs.plane_a_index_snapshot_hash = indexed.inputs.plane_a_index_snapshot_hash.clone();
    let seal = assemble_seal(&SealInput {
        current: inputs,
        indexed,
    })
    .map_err(|error| format!("unsupported observed stale Python seal: {error:?}"))?;
    let status = crate::index_read::baseline::status_report(seal)?;
    let reasons = status["reasons"]
        .as_array()
        .ok_or("missing stale Python workspace reasons")?;
    if status["verdict"] != "STALE"
        || reasons.as_slice()
            != [
                json!("ANALYSIS_INPUT_MISMATCH"),
                json!("WORKING_DIFF_MISMATCH"),
            ]
    {
        return Err("unsupported stale Python workspace reasons".into());
    }
    let reasons = reasons
        .iter()
        .map(|reason| reason.as_str().ok_or("invalid stale Python reason"))
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    let diagnostic = format!(
        "Could not confirm index binding (STALE: {reasons}); impact is reported without a freshness proof."
    );
    Ok((status, diagnostic))
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
fn compute_workspace_stale_block(
    root: &Path,
    observed: &InputObservation,
    rows: &Value,
    diagnostic: &str,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn Error>> {
    let patch = observed
        .replacement_patch()
        .ok_or("missing observed Python replacement")?;
    let paths = semctx_verify_diff::legacy_changed_files(patch)?;
    let head = observed.git["headCommit"]
        .as_str()
        .ok_or("missing Git HEAD")?;
    let co_changes = crate::index_v2_shared::strict_co_changes(root, &paths, head)
        .ok_or("cannot observe change history")?;
    let verification = semctx_verify_diff::compute_stale_python_workspace_replacement(
        patch,
        rows,
        &observed.configuration()?,
        &co_changes,
        diagnostic,
    )?;
    if verification.report["verdict"] != "BLOCK" {
        return Err("unsupported stale Python workspace verdict".into());
    }
    Ok(verification)
}

pub(crate) fn refuse(message: &str) -> i32 {
    eprintln!("semctx: [PYTHON_INDEX_PREVIEW_REFUSED] {message}");
    1
}

fn layout(root: &Path, staging: Option<&Path>) -> Result<(), Box<dyn Error>> {
    let workspace = root.join(".semctx");
    if !fs::symlink_metadata(&workspace)?.is_dir() {
        return Err("unsupported workspace".into());
    }
    let names = fs::read_dir(workspace)?
        .filter_map(|entry| match entry {
            Ok(entry) if Some(entry.path().as_path()) == staging => None,
            Ok(entry) => Some(Ok(entry.file_name())),
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !matches!(names.as_slice(), [name] if name == "config.json") {
        return Err(FIRST_INDEX_LAYOUT_REFUSAL.into());
    }
    if !fs::symlink_metadata(root.join(".gitmodules"))
        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        return Err("submodules unsupported".into());
    }
    Ok(())
}

fn git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>, Box<dyn Error>> {
    let args: Vec<_> = ["-c", "core.fsmonitor=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let output = semctx_git_observation::git_object_output(root, &args, 1024 * 1024)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err("Git observation unavailable".into());
    }
    Ok(output.stdout)
}

fn git_status(root: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    git_bytes(
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--",
            ".",
        ],
    )
}

fn tracked_patch(root: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    git_bytes(
        root,
        &[
            "--no-optional-locks",
            "-c",
            "diff.autoRefreshIndex=false",
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "HEAD",
            "--",
            ".",
        ],
    )
}

fn bound_claimless_inputs(
    root: &Path,
    head: &str,
    input: &Value,
    scope: InputScope,
    changed_paths: &[String],
) -> Result<Option<LocalWorkspaceExclude>, Box<dyn Error>> {
    let tree = git_bytes(root, &["ls-tree", "-r", "-z", "--full-tree", head])?;
    let listing = std::str::from_utf8(&tree)?
        .strip_suffix('\0')
        .ok_or("missing committed source paths")?;
    let mut links = input["retainedDocsLinks"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if !scope.has_docs_links() && !links.is_empty() {
        return Err("docs links are outside the Python source scope".into());
    }
    let entries = listing
        .split('\0')
        .map(|entry| {
            let (header, path) = entry
                .split_once('\t')
                .ok_or("invalid committed Python source path")?;
            let mut parts = header.split(' ');
            let mode = parts.next();
            let kind = parts.next();
            let oid = parts.next().ok_or("missing committed Python object ID")?;
            let accepted_mode = match mode {
                Some("100644" | "100755") => true,
                Some("120000") => links.remove(path).as_ref().and_then(Value::as_str) == Some(oid),
                _ => false,
            };
            if !accepted_mode
                || kind != Some("blob")
                || oid.len() != head.len()
                || !oid
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                || parts.next().is_some()
            {
                return Err("unsupported committed Python tree entry");
            }
            Ok((path, (oid, mode == Some("120000"))))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    if !links.is_empty() {
        return Err("retained docs links differ from the committed tree".into());
    }
    if entries.len() > 65 {
        return Err("too many committed paths for bounded Python source checks".into());
    }
    let paths: BTreeMap<_, _> = entries
        .into_iter()
        .filter_map(|(path, (oid, is_link))| (!is_link).then_some((path, oid)))
        .collect();
    let tracked = paths.keys().copied().collect::<BTreeSet<_>>();
    let workspace = scope.is_workspace();
    let local_exclude = if tracked.contains(".gitignore") {
        None
    } else {
        #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
        if scope == InputScope::Workspace {
            Some(LocalWorkspaceExclude::capture(root)?)
        } else {
            return Err("Git and producer discovery disagree on Python fixture inputs".into());
        }
        #[cfg(not(all(unix, feature = "python-workspace-unflagged-preview")))]
        return Err("Git and producer discovery disagree on Python fixture inputs".into());
    };
    let has_manifest = tracked.contains("pyproject.toml");
    if workspace && !has_manifest && !scope.has_docs_links() {
        return Err("missing committed Python workspace manifest".into());
    }
    if workspace
        && (changed_paths.len() > 1 || changed_paths.iter().any(|path| !path.ends_with(".py")))
    {
        return Err("unsupported Python workspace replacement paths".into());
    }
    let candidates = input["sidecar"]["discoveryLedger"]
        .as_array()
        .ok_or("missing candidate ledger")?;
    let analyzed = candidates
        .iter()
        .map(|candidate| {
            let paths = candidate["scope"]["selectedPaths"]
                .as_array()
                .ok_or("missing candidate path")?;
            let [path] = paths.as_slice() else {
                return Err("expected single-file Python scope");
            };
            let path = path.as_str().ok_or("invalid candidate path")?;
            let excluded_workspace_input = workspace
                && candidate["selectionDecision"] == "excluded"
                && candidate["analysisOutcome"] == "not_applicable"
                && candidate["selectionReasons"] == json!(["INCLUDE_MISS"])
                && candidate["analysisReasons"] == json!(["INCLUDE_MISS"])
                && !path.ends_with(".py")
                && candidate["scope"]["language"]
                    == if path.ends_with(".md") || path.ends_with(".mdx") {
                        "markdown"
                    } else {
                        "unknown"
                    };
            if excluded_workspace_input
                || !workspace
                    && path == ".gitignore"
                    && candidate["selectionDecision"] == "excluded"
                || path.ends_with(".py")
                    && (!workspace
                        || (candidate["selectionDecision"] == "selected"
                            && if has_manifest {
                                candidate["scope"]["workspaceUnitId"] == "workspace:."
                            } else {
                                candidate["scope"].get("workspaceUnitId").is_none()
                            }))
                    && candidate["scope"]["language"] == "python"
                    && candidate["analysisOutcome"] == "analyzed"
            {
                Ok(path)
            } else {
                Err("candidate outside clean Python publication slice")
            }
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    if tracked != analyzed || candidates.len() != analyzed.len() || tracked.len() < 2 {
        return Err("Git and producer discovery disagree on Python fixture inputs".into());
    }

    let captured = input["sourceDigests"]
        .as_object()
        .ok_or("missing captured Python source digests")?;
    let consumed = paths
        .keys()
        .copied()
        .filter(|path| {
            if workspace {
                path.ends_with(".py") || *path == "pyproject.toml"
            } else {
                *path != ".gitignore"
            }
        })
        .collect::<BTreeSet<_>>();
    if captured.keys().map(String::as_str).collect::<BTreeSet<_>>() != consumed
        || workspace && consumed.len() <= usize::from(has_manifest)
    {
        return Err("captured Python sources differ from the committed tree".into());
    }
    for (path, oid) in paths.into_iter().filter(|(path, _)| {
        consumed.contains(path) && !changed_paths.iter().any(|changed| changed == *path)
    }) {
        let blob = semctx_git_observation::read_local_git_blob(root, oid, 1024 * 1024 + 1)?;
        let digest = format!("{:x}", Sha256::digest(blob));
        if captured.get(path).and_then(Value::as_str) != Some(&digest) {
            return Err("captured Python source differs from its committed blob".into());
        }
    }

    if workspace && input["rows"]["claims"] != json!([]) {
        return Err("unsupported Python workspace claims".into());
    }
    let nodes = input["rows"]["graph"]["nodes"]
        .as_array()
        .ok_or("missing nodes")?;
    let edges = input["rows"]["graph"]["edges"]
        .as_array()
        .ok_or("missing edges")?;
    let ids = nodes
        .iter()
        .map(|node| {
            if !(matches!(
                node["kind"].as_str(),
                Some("repository" | "module" | "function" | "class")
            ) || workspace
                && node["kind"] == "test"
                && node["filePath"].as_str().is_some_and(|path| {
                    consumed.contains(path)
                        && path.ends_with(".py")
                        && node["id"] == format!("test:{path}")
                }))
            {
                return Err("node may contribute unsupported Python claims");
            }
            node["id"].as_str().ok_or("missing node id")
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    let edge_ids = edges
        .iter()
        .map(|edge| {
            if !matches!(
                edge["kind"].as_str(),
                Some("belongs_to" | "declares" | "imports")
            ) || !edge["from"].as_str().is_some_and(|id| ids.contains(id))
                || !edge["to"].as_str().is_some_and(|id| ids.contains(id))
            {
                return Err(
                    "edge may contribute unsupported Python claims or unresolved references",
                );
            }
            edge["id"].as_str().ok_or("missing edge id")
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    if ids.len() != nodes.len() || edge_ids.len() != edges.len() {
        return Err("duplicate Python fact IDs".into());
    }
    Ok(local_exclude)
}

#[derive(PartialEq)]
struct LocalWorkspaceExclude([u8; 32]);

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
impl LocalWorkspaceExclude {
    fn read(root: &Path) -> Result<Self, Box<dyn Error>> {
        use crate::anchored_local_read::{RetainedInput, open_nofollow_directory_chain};
        use std::{ffi::OsStr, os::fd::AsFd};

        let directory = open_nofollow_directory_chain(&root.join(".git/info"))?
            .pop()
            .ok_or("missing local Git exclude directory")?;
        let source = RetainedInput::open(directory.as_fd(), OsStr::new("exclude"))?;
        Ok(Self(Sha256::digest(source.bytes).into()))
    }

    fn capture(root: &Path) -> Result<Self, Box<dyn Error>> {
        let captured = Self::read(root)?;
        let rule = git_bytes(root, &["check-ignore", "-v", "--", ".semctx/"])?;
        let matched_line = rule
            .strip_prefix(b".git/info/exclude:")
            .and_then(|rule| rule.strip_suffix(b":/.semctx/\t.semctx/\n"));
        if matched_line.is_none_or(|line| line.is_empty() || !line.iter().all(u8::is_ascii_digit))
            || Self::read(root)? != captured
        {
            return Err("expected ordinary local Git exclusion for the Python workspace".into());
        }
        Ok(captured)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputScope {
    Strict,
    #[cfg(all(
        feature = "python-index-workspace-first-probe",
        any(
            unix,
            all(
                windows,
                feature = "native-only",
                feature = "python-index-windows-first-record-proof"
            )
        )
    ))]
    Workspace,
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    WorkspaceWithDocsLinks,
}

impl InputScope {
    fn is_workspace(self) -> bool {
        match self {
            Self::Strict => false,
            #[cfg(all(
                feature = "python-index-workspace-first-probe",
                any(
                    unix,
                    all(
                        windows,
                        feature = "native-only",
                        feature = "python-index-windows-first-record-proof"
                    )
                )
            ))]
            Self::Workspace => true,
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            Self::WorkspaceWithDocsLinks => true,
        }
    }

    fn has_docs_links(self) -> bool {
        #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
        if self == Self::WorkspaceWithDocsLinks {
            return true;
        }
        false
    }

    fn capture_clean_git(self, root: &Path) -> Result<Value, Box<dyn Error>> {
        #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
        if self.has_docs_links() {
            return Ok(
                semctx_verification_state_native::capture_clean_doc_links(root)?
                    .git_state()
                    .clone(),
            );
        }
        Ok(capture_clean_git_state(root)?)
    }

    fn capture(self, root: &Path) -> Result<Value, Box<dyn Error>> {
        match self {
            Self::Strict => python_index_inputs(root),
            #[cfg(all(
                feature = "python-index-workspace-first-probe",
                any(
                    unix,
                    all(
                        windows,
                        feature = "native-only",
                        feature = "python-index-windows-first-record-proof"
                    )
                )
            ))]
            Self::Workspace => Ok(workspace_input(
                semctx_python_extract::workspace_ledger_probe(root)?,
            )),
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            Self::WorkspaceWithDocsLinks => {
                let proof = semctx_verification_state_native::capture_clean_doc_links(root)?;
                let paths: Vec<_> = proof.paths_and_objects().map(|(path, _)| path).collect();
                let mut analyzed = workspace_input(
                    semctx_python_extract::workspace_ledger_with_docs_links(root, &paths)?,
                );
                proof.revalidate_names()?;
                analyzed["retainedDocsLinks"] =
                    json!(proof.paths_and_objects().collect::<BTreeMap<_, _>>());
                Ok(analyzed)
            }
        }
    }
}

#[cfg(all(
    feature = "python-index-workspace-first-probe",
    any(
        unix,
        all(
            windows,
            feature = "native-only",
            feature = "python-index-windows-first-record-proof"
        )
    )
))]
fn workspace_input(mut analyzed: Value) -> Value {
    analyzed["sourceDigests"] = analyzed["consumed"].take();
    analyzed
}

#[cfg(any(
    all(unix, feature = "python-workspace-unflagged-preview"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    )
))]
pub(crate) fn workspace_manifest_present(root: &Path) -> bool {
    fs::symlink_metadata(root.join("pyproject.toml")).is_ok_and(|entry| entry.is_file())
}

#[cfg(any(
    all(unix, feature = "python-workspace-unflagged-preview"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    )
))]
pub(crate) fn profiled_workspace_anchor(root: &Path) -> Option<FirstIndexWorkspace> {
    let anchor = profiled_python_config_anchor(root)?;
    workspace_manifest_present(anchor.root_path()).then_some(anchor)
}

#[cfg(any(
    all(unix, feature = "python-workspace-unflagged-preview"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    )
))]
pub(crate) fn profiled_python_config_anchor(root: &Path) -> Option<FirstIndexWorkspace> {
    let anchor = FirstIndexWorkspace::from_root(root).ok()?;
    strict_config(&semctx_python_extract::python_index_config(anchor.root_path()).ok()?)
        .then_some(anchor)
}

pub(crate) fn strict_config(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|config| config == json!({
        "version":2, "selectionMode":"globs-v1", "languages":{"python":"on"}, "include":["**/*.py"],
        "exclude":[], "docsDirs":[], "migrationsDirs":[], "testGlobs":[], "semanticProvider":"none",
        "blockingRules":[],
    }))
}

#[derive(PartialEq)]
pub(crate) struct InputObservation {
    pub(crate) git: Value,
    status: Vec<u8>,
    semantic: String,
    local_exclude: Option<LocalWorkspaceExclude>,
    pub(crate) analyzed: Value,
    scope: InputScope,
    pub(crate) replacement: Option<PythonReplacement>,
}

#[derive(PartialEq)]
pub(crate) struct PythonReplacement {
    pub(crate) paths: Vec<String>,
    pub(crate) patch: Vec<u8>,
    full_patch: Vec<u8>,
    staged_subset: Option<Vec<u8>>,
}

impl InputObservation {
    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    pub(crate) fn is_workspace(&self) -> bool {
        self.scope.is_workspace()
    }

    #[cfg(any(
        all(unix, feature = "python-index-first-record-preview"),
        all(
            windows,
            feature = "native-only",
            feature = "python-index-windows-first-record-proof"
        )
    ))]
    pub(crate) fn replacement_patch(&self) -> Option<&[u8]> {
        self.replacement
            .as_ref()
            .map(|replacement| replacement.patch.as_slice())
    }

    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    pub(crate) fn staged_subset(&self) -> Option<&[u8]> {
        self.replacement.as_ref()?.staged_subset.as_deref()
    }

    #[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
    pub(crate) fn captures_docs_links(&self) -> bool {
        self.scope.has_docs_links()
    }

    pub(crate) fn configuration(&self) -> Result<Value, Box<dyn Error>> {
        let raw = self.analyzed["rawConfig"]
            .as_str()
            .ok_or("missing captured Python configuration")?;
        Ok(serde_json::from_str(raw)?)
    }

    pub(crate) fn revalidate(&self, root: &Path) -> Result<(), Box<dyn Error>> {
        let current_git = if let Some(replacement) = &self.replacement {
            let (git, patch) = if let Some(staged) = &replacement.staged_subset {
                let current =
                    semctx_verification_state_native::capture_mixed_git_observation(root)?;
                let head = current.0["headCommit"]
                    .as_str()
                    .ok_or("missing mixed Git head")?;
                if capture_staged_subset(root, head, &current.1, &self.status)? != *staged {
                    return Err("staged patch changed during Python index observation".into());
                }
                current
            } else if self.git["indexStateHash"] != self.git["headTreeHash"] {
                semctx_verification_state_native::capture_staged_git_observation(root)?
            } else {
                capture_dirty_git_observation(root)?
            };
            if patch != replacement.patch || tracked_patch(root)? != replacement.full_patch {
                return Err("patch changed during Python index observation".into());
            }
            git
        } else {
            self.scope.capture_clean_git(root)?
        };
        if git_status(root)? != self.status || current_git != self.git {
            return Err("Git changed during Python index observation".into());
        }
        let head = self.git["headCommit"]
            .as_str()
            .ok_or("missing committed head")?;
        let changed_paths = self
            .replacement
            .as_ref()
            .map_or(&[][..], |replacement| replacement.paths.as_slice());
        if bound_claimless_inputs(root, head, &self.analyzed, self.scope, changed_paths)?
            != self.local_exclude
        {
            return Err("local Git exclusion changed during Python index observation".into());
        }
        self.revalidate_local(root)
    }

    pub(crate) fn revalidate_local(&self, root: &Path) -> Result<(), Box<dyn Error>> {
        #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
        if let Some(exclude) = &self.local_exclude
            && LocalWorkspaceExclude::read(root)? != *exclude
        {
            return Err("local Git exclusion changed during Python index observation".into());
        }
        if self.scope.capture(root)? != self.analyzed
            || observe_empty_model(root).map_err(|_| "unsupported semantic inputs")?
                != self.semantic
        {
            return Err("Python repository changed during index observation".into());
        }
        Ok(())
    }
}

pub(crate) fn reconstruct(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    reconstruct_clean(root, captured_at, tool_version, InputScope::Strict)
}

#[cfg(all(
    feature = "python-index-workspace-first-probe",
    any(
        unix,
        all(
            windows,
            feature = "native-only",
            feature = "python-index-windows-first-record-proof"
        )
    )
))]
pub(crate) fn reconstruct_workspace(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    reconstruct_clean(root, captured_at, tool_version, InputScope::Workspace)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn reconstruct_workspace_with_docs_links(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    reconstruct_clean(
        root,
        captured_at,
        tool_version,
        InputScope::WorkspaceWithDocsLinks,
    )
}

fn reconstruct_clean(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
    scope: InputScope,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    let git = scope.capture_clean_git(root)?;
    let status = git_status(root)?;
    let head = observe_clean_status(&status).map_err(|_| "expected clean Git status")?;
    if git["headCommit"] != head {
        return Err("Git head changed".into());
    }
    reconstruct_sources_with(root, captured_at, tool_version, git, status, None, scope)
}

#[cfg(all(
    windows,
    feature = "native-only",
    feature = "python-index-windows-first-record-proof"
))]
pub(crate) fn reconstruct_windows_dirty_recorded(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    let (git, patch) = capture_dirty_git_observation(root)?;
    let hunks = semctx_verify_diff::legacy_modified_hunks(&patch)?;
    let paths = semctx_verify_diff::python_replacement_paths(
        &hunks,
        semctx_verify_diff::PythonReplacementScope::SingleHunk,
    )?;
    let full_patch = tracked_patch(root)?;
    if git["indexStateHash"] != git["headTreeHash"]
        || semctx_verify_diff::legacy_changed_files(&full_patch)? != paths
    {
        return Err("unsupported recorded Windows Python patch scope".into());
    }
    let status = git_status(root)?;
    reconstruct_sources_with(
        root,
        captured_at,
        tool_version,
        git,
        status,
        Some(PythonReplacement {
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
            patch,
            full_patch,
            staged_subset: None,
        }),
        InputScope::Strict,
    )
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn reconstruct_recovery_replacements(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    reconstruct_replacements(
        root,
        captured_at,
        tool_version,
        semctx_verify_diff::PythonReplacementScope::Recovery,
        InputScope::Strict,
    )
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
pub(crate) fn reconstruct_workspace_replacement(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    reconstruct_replacements(
        root,
        captured_at,
        tool_version,
        semctx_verify_diff::PythonReplacementScope::SingleHunk,
        InputScope::Workspace,
    )
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn reconstruct_verification_replacements(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    reconstruct_replacements(
        root,
        captured_at,
        tool_version,
        semctx_verify_diff::PythonReplacementScope::ReadOnly,
        InputScope::Strict,
    )
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
fn reconstruct_replacements(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
    scope: semctx_verify_diff::PythonReplacementScope,
    input_scope: InputScope,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    let ((git, patch), mixed) = match capture_recovery_git(root) {
        Ok(observed) => (observed, false),
        Err(_) if scope == semctx_verify_diff::PythonReplacementScope::ReadOnly => (
            semctx_verification_state_native::capture_mixed_git_observation(root)?,
            true,
        ),
        Err(error) => return Err(error.into()),
    };
    let hunks = semctx_verify_diff::legacy_modified_hunks(&patch)?;
    let paths =
        semctx_verify_diff::python_replacement_paths(&hunks, scope).map_err(|_| match scope {
            semctx_verify_diff::PythonReplacementScope::SingleHunk => {
                "expected one Python replacement"
            }
            semctx_verify_diff::PythonReplacementScope::Recovery
            | semctx_verify_diff::PythonReplacementScope::ReadOnly => {
                "expected one or two Python replacements"
            }
        })?;
    if input_scope.is_workspace()
        && (scope != semctx_verify_diff::PythonReplacementScope::SingleHunk
            || git["indexStateHash"] != git["headTreeHash"])
    {
        return Err("Python workspace replacement requires one unstaged hunk".into());
    }
    let full_patch = tracked_patch(root)?;
    if semctx_verify_diff::legacy_changed_files(&full_patch)? != paths {
        return Err("different Python patch scopes".into());
    }
    if !mixed
        && git["indexStateHash"] != git["headTreeHash"]
        && git_bytes(
            root,
            &[
                "diff",
                "--cached",
                "--binary",
                "--full-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "HEAD",
                "--",
                ".",
            ],
        )? != full_patch
    {
        return Err("staged Python patch differs from the working tree".into());
    }
    let status = git_status(root)?;
    let staged_subset = if mixed {
        let head = git["headCommit"].as_str().ok_or("missing mixed Git head")?;
        Some(capture_staged_subset(root, head, &patch, &status)?)
    } else {
        None
    };
    let replacement = PythonReplacement {
        paths: paths.into_iter().map(str::to_owned).collect(),
        patch,
        full_patch,
        staged_subset,
    };
    reconstruct_sources_with(
        root,
        captured_at,
        tool_version,
        git,
        status,
        Some(replacement),
        input_scope,
    )
}

fn capture_staged_subset(
    root: &Path,
    head: &str,
    full: &[u8],
    status: &[u8],
) -> Result<Vec<u8>, Box<dyn Error>> {
    let changes = std::str::from_utf8(status)?
        .split_terminator('\0')
        .filter(|record| !record.starts_with("# "))
        .collect::<Vec<_>>();
    if changes.len() != 2
        || changes
            .iter()
            .filter(|record| record.starts_with("1 M. "))
            .count()
            != 1
        || changes
            .iter()
            .filter(|record| record.starts_with("1 .M "))
            .count()
            != 1
    {
        return Err("expected two disjoint staged and unstaged Python replacements".into());
    }
    let changed = changes
        .iter()
        .find(|record| record.starts_with("1 M. "))
        .and_then(|record| record.splitn(9, ' ').nth(8))
        .ok_or("missing staged Python path")?;
    let staged = git_bytes(
        root,
        &[
            "diff",
            "--staged",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            head,
            "--",
        ],
    )?;
    if semctx_verify_diff::legacy_changed_files(&staged)? != [changed] || staged.is_empty() {
        return Err("staged Python patch is outside its observed path".into());
    }
    let patch = std::str::from_utf8(full)?;
    let marker = format!("diff --git a/{changed} b/{changed}\n");
    let start = patch
        .match_indices(&marker)
        .find(|(offset, _)| *offset == 0 || patch.as_bytes()[offset - 1] == b'\n')
        .map(|(offset, _)| offset)
        .ok_or("missing staged Python patch in working tree")?;
    let end = patch[start + marker.len()..]
        .find("\ndiff --git ")
        .map_or(patch.len(), |offset| start + marker.len() + offset + 1);
    if patch.as_bytes()[start..end] != staged {
        return Err("staged Python patch differs from retained working tree".into());
    }
    Ok(staged)
}

fn reconstruct_sources_with(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
    git: Value,
    status: Vec<u8>,
    replacement: Option<PythonReplacement>,
    scope: InputScope,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    let head = git["headCommit"].as_str().ok_or("missing committed head")?;
    let semantic = observe_empty_model(root).map_err(|_| "expected empty semantic inputs")?;
    let analyzed = scope.capture(root)?;
    let changed_paths = replacement
        .as_ref()
        .map_or(&[][..], |replacement| replacement.paths.as_slice());
    let local_exclude = bound_claimless_inputs(root, head, &analyzed, scope, changed_paths)?;
    let config_file = analyzed["rawConfig"]
        .as_str()
        .ok_or("missing captured Python configuration")?;
    if !strict_config(config_file) {
        return Err("unsupported strict Python configuration".into());
    }
    let prepared = build_observed_index(
        root,
        captured_at,
        tool_version,
        head,
        &status,
        &analyzed,
        replacement.as_ref(),
    )?;
    let observed = InputObservation {
        git,
        status,
        semantic,
        local_exclude,
        analyzed,
        scope,
        replacement,
    };
    Ok((prepared, observed))
}

fn build_observed_index(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
    head: &str,
    status: &[u8],
    analyzed: &Value,
    replacement: Option<&PythonReplacement>,
) -> Result<PreparedIndex, Box<dyn Error>> {
    let plane = prepare_plane_a(
        &analyzed["rows"],
        &analyzed["sidecar"],
        &analyzed["workspace"],
        &json!([]),
        captured_at,
        head,
    )?;
    let input = PublicationInput {
        captured_at: captured_at.to_owned(),
        repository_identity: analyzed["workspace"]["repositoryId"]
            .as_str()
            .ok_or("missing identity")?
            .to_owned(),
        git_status: status.to_vec(),
        repository_graph_hash: plane.graph_hash,
        analysis_input_hash: analyzed["analysisInputHash"]
            .as_str()
            .ok_or("missing input hash")?
            .to_owned(),
        tracked_patch: replacement
            .as_ref()
            .map_or_else(Vec::new, |replacement| replacement.full_patch.clone()),
        plane_a_index_snapshot_hash: plane.snapshot_hash,
        store_schema_version: SCHEMA_VERSION.parse()?,
        tool_version: tool_version.to_owned(),
        attestation_absent: true,
    };
    let publication = if let Some(replacement) = replacement {
        let source_digests = replacement
            .paths
            .iter()
            .map(|path| {
                let digest = analyzed["sourceDigests"][path]
                    .as_str()
                    .ok_or("missing Python postimage digest")?;
                Ok::<_, &str>((path.as_str(), digest))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        reconstruct_python_replacement_binding(root, input, &source_digests)
    } else {
        prepare_publication(root, input)
    }
    .map_err(|error| format!("unsupported control publication: {error:?}"))?;
    if publication.seal["headAtCapture"] != head {
        return Err("Python Git observations disagree".into());
    }
    let mut metadata = plane.metadata;
    metadata.extend(publication.metadata);
    Ok(PreparedIndex {
        rows: analyzed["rows"].clone(),
        metadata,
        seal: publication.seal,
    })
}

pub(crate) fn write(anchor: &FirstIndexWorkspace) -> Result<Value, Box<dyn Error>> {
    write_with(anchor, reconstruct)
}

pub(crate) fn write_with(
    anchor: &FirstIndexWorkspace,
    reconstruct: Reconstruct,
) -> Result<Value, Box<dyn Error>> {
    write_with_fence(anchor, reconstruct, |_| Ok(()))
}

pub(crate) fn write_with_fence(
    anchor: &FirstIndexWorkspace,
    reconstruct: Reconstruct,
    fence: impl FnOnce(&InputObservation) -> Result<(), Box<dyn Error>>,
) -> Result<Value, Box<dyn Error>> {
    let root = anchor.root_path();
    layout(root, None)?;
    let (observed, report, snapshot) = prepare_index(root, reconstruct)?;
    anchor.publish_first_if(&snapshot, |staging| {
        observed.revalidate(root)?;
        layout(root, Some(staging))?;
        fence(&observed)
    })?;
    Ok(report)
}

pub(crate) fn rewrite(anchor: &FirstIndexWorkspace) -> Result<(Value, bool), Box<dyn Error>> {
    let root = anchor.root_path();
    let baseline = super::index_record::Baseline::capture(root)
        .ok_or("verification baseline is outside the Python preview")?;
    let before = semctx_verification_state_native::capture_recordable_git_observation(root)?;
    if !before.1.is_empty() {
        return Err("Python re-index requires a clean working tree".into());
    }
    let replacement = prepare_replacement(root, &before)?;
    let report = replacement.publish(anchor, &before, || baseline.still_matches(root))?;
    Ok((report, baseline.is_stale(&before.0)))
}

pub(crate) struct IndexReplacement {
    pub(crate) prior: IndexGeneration,
    pub(crate) observed: InputObservation,
    pub(crate) report: Value,
    snapshot: IndexSnapshot,
}

impl IndexReplacement {
    pub(crate) fn publish(
        self,
        anchor: &FirstIndexWorkspace,
        before: &(Value, Vec<u8>),
        baseline_matches: impl FnOnce() -> bool,
    ) -> Result<Value, Box<dyn Error>> {
        self.publish_checked(anchor, before, || {
            if !baseline_matches() {
                return Err("verification baseline changed before Python index replacement".into());
            }
            Ok(())
        })
    }

    pub(crate) fn publish_checked(
        self,
        anchor: &FirstIndexWorkspace,
        before: &(Value, Vec<u8>),
        fence: impl FnOnce() -> Result<(), Box<dyn Error>>,
    ) -> Result<Value, Box<dyn Error>> {
        let root = anchor.root_path();
        anchor.replace_existing_if(&self.prior, &self.snapshot, || {
            self.observed.revalidate(root)?;
            #[cfg(all(unix, feature = "python-index-first-record-preview"))]
            let current = {
                #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
                if self.observed.captures_docs_links() {
                    let mapped = semctx_verification_state_native::capture_clean_doc_links(root)?;
                    (mapped.git_state().clone(), Vec::new())
                } else {
                    capture_recovery_git(root)?
                }
                #[cfg(not(all(unix, feature = "python-workspace-unflagged-preview")))]
                capture_recovery_git(root)?
            };
            #[cfg(all(
                windows,
                feature = "native-only",
                feature = "python-index-windows-first-record-proof"
            ))]
            let current = if before.1.is_empty() {
                (capture_clean_git_state(root)?, Vec::new())
            } else {
                capture_dirty_git_observation(root)?
            };
            #[cfg(not(any(
                all(unix, feature = "python-index-first-record-preview"),
                all(
                    windows,
                    feature = "native-only",
                    feature = "python-index-windows-first-record-proof"
                )
            )))]
            let current =
                semctx_verification_state_native::capture_recordable_git_observation(root)?;
            if &current != before {
                return Err("Git changed before Python index replacement".into());
            }
            self.observed.revalidate_local(root)?;
            fence()
        })?;
        Ok(self.report)
    }
}

pub(crate) fn prepare_replacement(
    root: &Path,
    before: &(Value, Vec<u8>),
) -> Result<IndexReplacement, Box<dyn Error>> {
    prepare_replacement_with(root, before, || {
        if before.1.is_empty() {
            prepare(root)
        } else {
            #[cfg(all(unix, feature = "python-index-first-record-preview"))]
            {
                prepare_index(root, reconstruct_recovery_replacements)
            }
            #[cfg(not(all(unix, feature = "python-index-first-record-preview")))]
            return Err("Python re-index requires a clean working tree".into());
        }
    })
}

pub(crate) fn prepare_replacement_with(
    root: &Path,
    before: &(Value, Vec<u8>),
    prepare: impl FnOnce() -> Result<(InputObservation, Value, IndexSnapshot), Box<dyn Error>>,
) -> Result<IndexReplacement, Box<dyn Error>> {
    let database = semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("existing Python index is unavailable: {error:?}"))?;
    let prior = capture_index_generation(&database)?;
    if prior
        .metadata()
        .contains_key("control_attestation_index_v1")
    {
        return Err("attestations are outside the Python re-index preview".into());
    }
    let (observed, report, snapshot) = prepare()?;
    if observed.git != before.0 {
        return Err("Git changed before Python index replacement".into());
    }
    let metadata = prior.metadata();
    let required = ["schema_version", "node_count", "edge_count"];
    if metadata.len() != snapshot.metadata.len() + required.len()
        || !required.iter().all(|key| metadata.contains_key(*key))
        || !snapshot
            .metadata
            .keys()
            .all(|key| metadata.contains_key(key))
    {
        return Err("existing Python index metadata is outside the preview".into());
    }
    Ok(IndexReplacement {
        prior,
        observed,
        report,
        snapshot,
    })
}

fn prepare(root: &Path) -> Result<(InputObservation, Value, IndexSnapshot), Box<dyn Error>> {
    prepare_index(root, reconstruct)
}

pub(crate) type Reconstruct =
    fn(&Path, &str, &str) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>>;

pub(crate) fn prepare_index(
    root: &Path,
    reconstruct: Reconstruct,
) -> Result<(InputObservation, Value, IndexSnapshot), Box<dyn Error>> {
    let captured_at = time::OffsetDateTime::now_utc().format(FORMAT)?;
    let app: Value =
        serde_json::from_str(include_str!("../../../packages/app-services/package.json"))?;
    let tool_version = format!(
        "{}@{}",
        app["name"].as_str().ok_or("missing app name")?,
        app["version"].as_str().ok_or("missing app version")?
    );
    let (prepared, observed) = reconstruct(root, &captured_at, &tool_version)?;
    let report = super::index_record::index_payload(&prepared, json!(1))?;
    let mut serialized = prepared.rows;
    serialized["metadata"] = serde_json::to_value(prepared.metadata)?;
    let snapshot = serde_json::from_value(serialized)?;
    Ok((observed, report, snapshot))
}
