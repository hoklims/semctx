use std::path::Path;

use serde_json::Value;
#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(
        windows,
        feature = "native-only",
        feature = "python-index-windows-first-record-proof"
    )
))]
use serde_json::json;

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
use super::baseline::RecordedPythonWorkspace;
use super::baseline::{
    Failure, assess_checkpointed_index, read_index, status_report, valid_baseline,
};
use crate::index_v2_shared::stale_baseline_status;

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn mcp_python_workspace(root: &Path) -> Option<RecordedPythonWorkspace> {
    let version = crate::index_v2_shared::tool_version()?;
    semctx_python_extract::with_workspace_extraction_reuse(|| {
        observe_ordinary_python_workspace_index(root, &version).ok()
    })
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn mcp_python_workspace_health(root: &Path) -> Option<Value> {
    let observed = mcp_python_workspace(root)?;
    super::health::index_health_projection(
        &observed.status,
        &observed.plane,
        super::health::HealthProducer::PythonWorkspace,
    )
    .ok()
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn rebuilt_python_replacement_health(
    root: &Path,
    expected: &semctx_sql_index::PreparedIndex,
    git: &Value,
) -> Result<Value, Failure> {
    let (snapshot, indexed) = read_index(root)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, expected, git)?;
    if seal != expected.seal {
        return Err("the rebuilt Python generation differs from its verified replacement".into());
    }
    let status = status_report(seal)?;
    if status["verdict"] != "DIRTY_KNOWN" {
        return Err("expected a bound dirty Python generation".into());
    }
    super::health::index_health(&status, &plane)
}

pub(crate) fn assess_python(root: &Path, tool_version: &str) -> Result<(Value, Value), Failure> {
    let assessment = observe_python_index(root, tool_version)
        .map(|observation| (observation.status, observation.plane))
        .or_else(|_| assess_python_prior_head(root, tool_version));
    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    let assessment = assessment.or_else(|_| {
        observe_python_recovery_replacements(root, tool_version)
            .map(|observation| (observation.status, observation.plane))
    });
    assessment
}

#[derive(PartialEq)]
pub(crate) struct PythonIndexObservation {
    pub(crate) status: Value,
    pub(crate) plane: Value,
    pub(crate) rows: Value,
    pub(crate) config: Value,
    #[cfg(any(
        all(unix, feature = "python-index-first-record-preview"),
        all(windows, feature = "python-index-windows-first-record-proof")
    ))]
    pub(crate) inputs: crate::index_python::InputObservation,
    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    pub(crate) semantic_input_hash: String,
    #[cfg(any(
        all(unix, feature = "python-index-first-record-preview"),
        all(windows, feature = "python-index-windows-first-record-proof")
    ))]
    pub(crate) baseline: Option<Vec<u8>>,
}

pub(crate) fn observe_python_index(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_current_python_generation(root, tool_version, crate::index_python::reconstruct)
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
pub(crate) fn observe_python_workspace_index(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_current_python_generation(
        root,
        tool_version,
        crate::index_python::reconstruct_workspace,
    )
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_python_workspace_index_with_docs_links(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_current_python_generation(
        root,
        tool_version,
        crate::index_python::reconstruct_workspace_with_docs_links,
    )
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
pub(crate) fn observe_current_recorded_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let clean = observe_recorded_python_workspace_index(anchor, tool_version);
    #[cfg(unix)]
    let clean =
        clean.or_else(|_| observe_recorded_dirty_python_workspace_index(anchor, tool_version));
    clean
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
pub(crate) fn observe_recorded_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    use semctx_verification_state_native::capture_baseline;

    let baseline = capture_baseline(anchor.root_path())?;
    observe_clean_python_workspace(
        anchor,
        tool_version,
        &baseline,
        PythonWorkspaceRecordTime::Indexed,
    )
    .map(|(workspace, _)| workspace)
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) fn observe_windows_profiled_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    observe_with_held_windows_python_database(anchor.root_path(), || {
        observe_recorded_python_workspace_index(anchor, tool_version)
    })
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) fn observe_windows_python_workspace_for_verification(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let baseline = semctx_verification_state_native::capture_baseline(anchor.root_path())?;
    observe_held_clean_windows_python_workspace(anchor, tool_version, &baseline)
        .map(|(workspace, _)| workspace)
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) fn observe_held_clean_windows_python_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    let root = anchor.root_path();
    observe_with_held_windows_python_database(root, || {
        observe_clean_python_workspace_with(
            anchor,
            tool_version,
            baseline,
            PythonWorkspaceRecordTime::IndexedWindowsVerification,
            crate::index_python::reconstruct_workspace,
            |observed| observed.revalidate(root),
        )
    })
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) fn observe_with_held_windows_python_database<T>(
    root: &Path,
    observe: impl FnOnce() -> Result<T, Failure>,
) -> Result<T, Failure> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };

    let path = semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("{error:?}"))?;
    let database = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    let attributes = database.metadata()?;
    if !attributes.is_file() || attributes.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err("unsupported Windows Python workspace database".into());
    }
    let observation = observe()?;
    let confirmed_path = semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("{error:?}"))?;
    if confirmed_path != path {
        return Err("Windows Python workspace database changed during capture".into());
    }
    Ok(observation)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_ordinary_python_workspace_index(
    root: &Path,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let anchor = crate::index_python::profiled_python_config_anchor(root)
        .ok_or("unsupported ordinary Python configuration")?;
    let root = anchor.root_path();
    if let Ok(links) = semctx_verification_state_native::capture_clean_doc_links(root) {
        let baseline = semctx_verification_state_native::capture_baseline(root)?;
        return observe_linked_python_workspace(
            &anchor,
            tool_version,
            &baseline,
            PythonWorkspaceRecordTime::Indexed,
            &links,
        )
        .map(|(workspace, _)| workspace);
    }
    if !crate::index_python::workspace_manifest_present(root) {
        return Err("missing ordinary Python workspace manifest".into());
    }
    observe_profiled_python_workspace_index(&anchor, tool_version)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_linked_python_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
    clock: PythonWorkspaceRecordTime,
    links: &semctx_verification_state_native::CleanDocLinks,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    observe_clean_python_workspace_with(
        anchor,
        tool_version,
        baseline,
        clock,
        crate::index_python::reconstruct_workspace_with_docs_links,
        |observed| {
            if &observed.git != links.git_state() {
                return Err("tracked docs link generation changed".into());
            }
            observed.revalidate_local(anchor.root_path())?;
            links.revalidate_names()?;
            Ok(())
        },
    )
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_profiled_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let baseline = semctx_verification_state_native::capture_baseline(anchor.root_path())?;
    observe_profiled_python_workspace_generation(anchor, tool_version, &baseline)
        .or_else(|_| {
            crate::index_python::observe_stale_python_workspace(anchor, tool_version, &baseline)
        })
        .map(|(workspace, _)| workspace)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_profiled_python_workspace_generation(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    let clock = PythonWorkspaceRecordTime::Verified;
    observe_clean_python_workspace(anchor, tool_version, baseline, clock)
        .or_else(|_| observe_dirty_python_workspace(anchor, tool_version, baseline, clock))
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
#[derive(Clone, Copy)]
pub(crate) enum PythonWorkspaceRecordTime {
    Indexed,
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    ))]
    IndexedWindowsVerification,
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    Verified,
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    LinkedRepeat,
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
impl PythonWorkspaceRecordTime {
    fn resolve(
        self,
        seal: &Value,
        _baseline: &semctx_verification_state_native::PriorBaseline,
    ) -> Result<String, Failure> {
        Ok(match self {
            Self::Indexed => seal["indexedAt"]
                .as_str()
                .ok_or("missing index time")?
                .to_owned(),
            #[cfg(all(
                windows,
                target_arch = "x86_64",
                feature = "windows-python-workspace-unflagged-preview"
            ))]
            Self::IndexedWindowsVerification => Self::Indexed.resolve(seal, _baseline)?,
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            Self::Verified => valid_baseline(_baseline.bytes())?["recordedAt"]
                .as_str()
                .ok_or("missing verification time")?
                .to_owned(),
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            Self::LinkedRepeat => {
                let state = valid_baseline(_baseline.bytes())?;
                let recorded = state["recordedAt"]
                    .as_str()
                    .ok_or("missing verification time")?;
                let indexed = seal["indexedAt"]
                    .as_str()
                    .filter(|value| crate::index_v2_shared::canonical_recorded_time(value))
                    .ok_or("invalid linked workspace index time")?;
                let instant = time::OffsetDateTime::parse(
                    indexed,
                    &time::format_description::well_known::Rfc3339,
                )?;
                if recorded > indexed || instant > time::OffsetDateTime::now_utc() {
                    return Err("unsupported future linked Python verification time".into());
                }
                recorded.to_owned()
            }
        })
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
pub(crate) fn observe_clean_python_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
    clock: PythonWorkspaceRecordTime,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    observe_clean_python_workspace_with(
        anchor,
        tool_version,
        baseline,
        clock,
        crate::index_python::reconstruct_workspace,
        |_| Ok(()),
    )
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
pub(crate) fn observe_clean_python_workspace_with(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
    clock: PythonWorkspaceRecordTime,
    reconstruct: ReconstructPython,
    finish: impl FnOnce(&crate::index_python::InputObservation) -> Result<(), Failure>,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    use semctx_verification_state_native::{
        fingerprint_verification_source, verification_state_bytes,
    };

    let root = anchor.root_path();
    #[cfg(unix)]
    anchor.current_workspace()?;
    let (snapshot, indexed) = read_index(root)?;
    let (expected, observed) = reconstruct(root, &indexed.captured_at, tool_version)?;
    let git = &observed.git;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, &expected, git)?;
    if seal != expected.seal {
        return Err("Python workspace index differs from its clean repository".into());
    }
    let status = status_report(seal.clone())?;
    let head = git["headCommit"].as_str().ok_or("missing committed head")?;
    let recorded_at = clock.resolve(&seal, baseline)?;
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    let persisted = (matches!(clock, PythonWorkspaceRecordTime::Verified)
        || observed.captures_docs_links())
    .then(|| crate::index_python::check_workspace_generation(root, &expected))
    .transpose()?;
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    let verified_rows = persisted.as_ref().unwrap_or(&expected.rows);
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    ))]
    let persisted = matches!(clock, PythonWorkspaceRecordTime::IndexedWindowsVerification)
        .then(|| crate::index_python::check_held_windows_workspace_generation(root, &expected))
        .transpose()?;
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    ))]
    let verified_rows = persisted.as_ref().unwrap_or(&expected.rows);
    #[cfg(not(any(
        all(unix, feature = "python-workspace-unflagged-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-workspace-unflagged-preview"
        )
    )))]
    let verified_rows = &expected.rows;
    let verification = semctx_verify_diff::compute_verified_python_diff(
        &[],
        verified_rows,
        &observed.configuration()?,
        &[],
    )?;
    if status["verdict"] != "FRESH" || verification.report["verdict"] != "PASS" {
        return Err("unsupported recorded Python workspace verdict".into());
    }
    let input = json!({
        "before": git, "after": git, "analyzedSourceHash": fingerprint_verification_source(head, &[]),
        "verdict": verification.report["verdict"], "recordedAt": recorded_at,
    });
    if verification_state_bytes(&input.to_string())? != baseline.bytes() {
        return Err("Python workspace baseline differs from its clean verification".into());
    }
    observed.revalidate(root)?;
    let (snapshot, indexed) = read_index(root)?;
    let (final_seal, final_plane) = assess_checkpointed_index(snapshot, indexed, &expected, git)?;
    if final_seal != seal || final_plane != plane {
        return Err("Python workspace index changed during capture".into());
    }
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    if let Some(persisted) = persisted {
        if crate::index_python::check_workspace_generation_during(root, &expected, || {
            finish(&observed)
        })? != persisted
        {
            return Err("clean Python workspace index changed during capture".into());
        }
    } else {
        finish(&observed)?;
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    ))]
    if let Some(persisted) = persisted
        && crate::index_python::check_held_windows_workspace_generation(root, &expected)?
            != persisted
    {
        return Err("clean Windows Python workspace index changed during verification".into());
    }
    #[cfg(not(all(unix, feature = "python-workspace-unflagged-preview")))]
    finish(&observed)?;
    baseline.revalidate(root)?;
    semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("{error:?}"))?;
    #[cfg(unix)]
    anchor.current_workspace()?;
    Ok((
        RecordedPythonWorkspace {
            status,
            plane,
            verification,
        },
        git.clone(),
    ))
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
fn observe_recorded_dirty_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let baseline = semctx_verification_state_native::capture_baseline(anchor.root_path())?;
    observe_dirty_python_workspace(
        anchor,
        tool_version,
        &baseline,
        PythonWorkspaceRecordTime::Indexed,
    )
    .map(|(workspace, _)| workspace)
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
fn observe_dirty_python_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
    clock: PythonWorkspaceRecordTime,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    use semctx_verification_state_native::{
        fingerprint_verification_source, verification_state_bytes,
    };
    let root = anchor.root_path();
    anchor.current_workspace()?;
    let BoundPythonGeneration {
        expected,
        observed,
        seal,
        plane,
    } = read_bound_python_generation(
        root,
        tool_version,
        crate::index_python::reconstruct_workspace_replacement,
        |_| Ok(()),
    )?;
    let git = &observed.git;
    let patch = observed
        .replacement_patch()
        .ok_or("missing workspace replacement diff")?;
    let status = status_report(seal.clone())?;
    if status["verdict"] != "DIRTY_KNOWN" {
        return Err("unsupported recorded dirty Python workspace status".into());
    }
    let rows = crate::index_python::check_workspace_generation(root, &expected)?;
    let paths = semctx_verify_diff::legacy_changed_files(patch)?;
    let health = super::health::index_health_projection(
        &status,
        &plane,
        super::health::HealthProducer::PythonWorkspace,
    )?;
    crate::verify_clean::verify_partial_scope(&health, &paths)
        .ok_or("unsupported recorded dirty Python workspace coverage")?;
    let head = git["headCommit"].as_str().ok_or("missing committed head")?;
    let co_changes = crate::verify_clean::range::co_changes(root, &paths, head)
        .ok_or("cannot observe change history")?;
    let verification = semctx_verify_diff::compute_verified_python_workspace_replacement(
        patch,
        &rows,
        &observed.configuration()?,
        &co_changes,
    )?;
    if verification.report["verdict"] != "WARN" {
        return Err("unsupported recorded dirty Python workspace verdict".into());
    }
    let recorded_at = clock.resolve(&seal, baseline)?;
    let input = json!({
        "before": git, "after": git, "analyzedSourceHash": fingerprint_verification_source(head, patch),
        "verdict": verification.report["verdict"], "recordedAt": recorded_at,
    });
    if verification_state_bytes(&input.to_string())? != baseline.bytes() {
        return Err("dirty Python workspace baseline differs from its verified replacement".into());
    }
    observed.revalidate(root)?;
    if crate::index_python::check_workspace_generation(root, &expected)? != rows {
        return Err("dirty Python workspace index changed during capture".into());
    }
    baseline.revalidate(root)?;
    anchor.current_workspace()?;
    Ok((
        RecordedPythonWorkspace {
            status,
            plane,
            verification,
        },
        git.clone(),
    ))
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn observe_python_recovery_replacements(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_python_replacement_generation(
        root,
        tool_version,
        crate::index_python::reconstruct_recovery_replacements,
    )
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn observe_python_verification_replacements(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_python_replacement_generation(
        root,
        tool_version,
        crate::index_python::reconstruct_verification_replacements,
    )
}

#[cfg(all(
    windows,
    feature = "native-only",
    feature = "python-index-windows-first-record-proof"
))]
pub(crate) fn observe_windows_recorded_python_replacement(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    let observation = observe_python_replacement_generation(
        anchor.root_path(),
        tool_version,
        crate::index_python::reconstruct_windows_dirty_recorded,
    )?;
    let patch = observation
        .inputs
        .replacement_patch()
        .ok_or("missing recorded Python patch")?;
    let verification = semctx_verify_diff::compute_verified_python_replacement(
        patch,
        &observation.rows,
        &observation.config,
        &[],
    )?;
    let time = observation.status["freshnessSeal"]["indexedAt"]
        .as_str()
        .ok_or("missing recorded index time")?;
    let input = json!({
        "before": observation.inputs.git, "after": observation.inputs.git,
        "analyzedSourceHash": observation.inputs.git["analyzedSourceHash"],
        "verdict": verification.report["verdict"], "recordedAt": time,
    });
    if verification.report["verdict"] != "WARN"
        || observation.baseline.as_deref()
            != Some(
                semctx_verification_state_native::verification_state_bytes(&input.to_string())?
                    .as_slice(),
            )
    {
        return Err("recorded Python v3 differs from its verified replacement".into());
    }
    Ok(observation)
}

#[cfg(all(
    windows,
    feature = "native-only",
    feature = "python-index-windows-first-record-proof"
))]
pub(crate) fn observe_windows_python_transition(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    before: &(Value, Vec<u8>),
    expected_seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
) -> Result<(Value, Value, Value, crate::index_python::InputObservation), Failure> {
    let root = anchor.root_path();
    let BoundPythonGeneration {
        expected,
        observed,
        seal,
        plane,
    } = read_bound_python_generation(
        root,
        tool_version,
        crate::index_python::reconstruct_windows_dirty_recorded,
        |git| {
            if git != &before.0 {
                return Err("Git changed during Python transition".into());
            }
            prior.revalidate(root)?;
            Ok(())
        },
    )?;
    if &seal != expected_seal || observed.replacement_patch() != Some(&before.1) {
        return Err("rebuilt Python generation differs during transition".into());
    }
    let status = status_report(seal)?;
    if status["verdict"] != "DIRTY_KNOWN" {
        return Err("expected a bound dirty Python generation".into());
    }
    prior.revalidate(root)?;
    Ok((
        expected.rows,
        observed.configuration()?,
        super::health::index_health(&status, &plane)?,
        observed,
    ))
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(
        windows,
        feature = "native-only",
        feature = "python-index-windows-first-record-proof"
    )
))]
fn observe_python_replacement_generation(
    root: &Path,
    tool_version: &str,
    reconstruct: ReconstructPython,
) -> Result<PythonIndexObservation, Failure> {
    let observation = observe_current_python_generation(root, tool_version, reconstruct)?;
    let baseline: Value = serde_json::from_slice(
        observation
            .baseline
            .as_deref()
            .ok_or("missing dirty Python verification baseline")?,
    )?;
    let git = observation
        .inputs
        .git
        .as_object()
        .ok_or("invalid Python Git evidence")?;
    if observation.status["verdict"] != "DIRTY_KNOWN"
        || git.iter().any(|(key, value)| baseline[key] != *value)
    {
        return Err("unbound dirty Python verification state".into());
    }
    Ok(observation)
}

type ReconstructPython = fn(
    &Path,
    &str,
    &str,
) -> Result<
    (
        semctx_sql_index::PreparedIndex,
        crate::index_python::InputObservation,
    ),
    Failure,
>;

fn observe_current_python_generation(
    root: &Path,
    tool_version: &str,
    reconstruct: ReconstructPython,
) -> Result<PythonIndexObservation, Failure> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let baseline = observe_python_baseline(&root)?;
    let BoundPythonGeneration {
        expected,
        observed,
        seal,
        plane,
    } = read_bound_python_generation(&root, tool_version, reconstruct, |git| {
        if let Some(bytes) = &baseline {
            let state = valid_baseline(bytes)?;
            if state["contentStateHash"] != git["contentStateHash"]
                || state["repositoryStateHash"] != git["repositoryStateHash"]
            {
                return Err("unsupported stale Python verification baseline".into());
            }
        }
        Ok(())
    })?;
    if observe_python_baseline(&root)? != baseline {
        return Err("Python baseline changed during capture".into());
    }
    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    let semantic_input_hash = {
        use base64::Engine as _;
        use semctx_canonical::digest_canonical;
        let bytes = baseline
            .as_ref()
            .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes));
        let baseline = digest_canonical(&json!({
            "kind": "verification_baseline_observation_v1",
            "status": if bytes.is_some() { "valid" } else { "missing" },
            "bytes": bytes,
        }))?;
        let lifecycle = digest_canonical(&json!({
            "pointer": {"state": "missing", "diagnostics": []}, "baseline": baseline
        }))?;
        digest_canonical(&json!({
            "semanticModelHash": seal["semanticModelHash"], "lifecycleInputHash": lifecycle
        }))?
    };
    let config = observed.configuration()?;
    Ok(PythonIndexObservation {
        status: status_report(seal)?,
        plane,
        rows: expected.rows,
        config,
        #[cfg(any(
            all(unix, feature = "python-index-first-record-preview"),
            all(windows, feature = "python-index-windows-first-record-proof")
        ))]
        inputs: observed,
        #[cfg(all(unix, feature = "python-index-first-record-preview"))]
        semantic_input_hash,
        #[cfg(any(
            all(unix, feature = "python-index-first-record-preview"),
            all(windows, feature = "python-index-windows-first-record-proof")
        ))]
        baseline,
    })
}

struct BoundPythonGeneration {
    expected: semctx_sql_index::PreparedIndex,
    observed: crate::index_python::InputObservation,
    seal: Value,
    plane: Value,
}

fn read_bound_python_generation(
    root: &Path,
    tool_version: &str,
    reconstruct: ReconstructPython,
    validate_evidence: impl FnOnce(&Value) -> Result<(), Failure>,
) -> Result<BoundPythonGeneration, Failure> {
    let (snapshot, indexed) = read_index(root)?;
    let (expected, observed) = reconstruct(root, &indexed.captured_at, tool_version)?;
    validate_evidence(&observed.git)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, &expected, &observed.git)?;
    if seal != expected.seal {
        return Err("Python index does not match the observed repository".into());
    }
    observed.revalidate(root)?;
    let (snapshot, indexed) = read_index(root)?;
    let (final_seal, final_plane) =
        assess_checkpointed_index(snapshot, indexed, &expected, &observed.git)?;
    if final_seal != seal || final_plane != plane {
        return Err("Python index changed during capture".into());
    }
    Ok(BoundPythonGeneration {
        expected,
        observed,
        seal,
        plane,
    })
}

fn assess_python_prior_head(root: &Path, tool_version: &str) -> Result<(Value, Value), Failure> {
    use semctx_verification_state_native::{capture_baseline, reconstruct_clean_parent_git_state};

    let root = semctx_index_publication::canonical_repository_path(root)?;
    let prior = capture_baseline(&root)?;
    let state = valid_baseline(prior.bytes())?;
    if state["verdict"] != "PASS" {
        return Err("unsupported prior Python verification verdict".into());
    }
    let old = state["headCommit"].as_str().ok_or("missing prior HEAD")?;
    let BoundPythonGeneration { plane, .. } = read_bound_python_generation(
        &root,
        tool_version,
        crate::index_python::reconstruct,
        |git| {
            let head = git["headCommit"].as_str().ok_or("missing current HEAD")?;
            if head == old
                || state["contentStateHash"] == git["contentStateHash"]
                || state["repositoryStateHash"] == git["repositoryStateHash"]
            {
                return Err("expected Python source to differ from the prior HEAD".into());
            }
            let historical = reconstruct_clean_parent_git_state(&root, head, old)?;
            if historical
                .as_object()
                .ok_or("invalid clean parent state")?
                .iter()
                .any(|(field, value)| state[field] != *value)
            {
                return Err("Python baseline does not bind the clean parent".into());
            }
            Ok(())
        },
    )?;
    if capture_baseline(&root)?.bytes() != prior.bytes() {
        return Err("Python prior baseline changed during capture".into());
    }
    Ok((stale_baseline_status(), plane))
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn observe_python_baseline(root: &Path) -> Result<Option<Vec<u8>>, Failure> {
    match semctx_verification_state_native::capture_baseline(root) {
        Ok(baseline) => Ok(Some(baseline.bytes().to_vec())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
)))]
fn observe_python_baseline(root: &Path) -> Result<Option<Vec<u8>>, Failure> {
    if super::baseline::optional_baseline(root)?.is_some() {
        return Err("unsupported Python verification baseline".into());
    }
    Ok(None)
}
