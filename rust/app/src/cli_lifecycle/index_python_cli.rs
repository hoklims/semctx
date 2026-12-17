#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use semctx_index_write::FirstIndexWorkspace;
use semctx_python_extract::python_index_config;
#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
use serde_json::Value;
#[cfg(any(
    test,
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
use serde_json::json;

use crate::index_python::*;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let args: Vec<_> = args.iter().map(|arg| arg.to_str()).collect::<Option<_>>()?;
    let parsed = semctx_cli_args::parse_args(&args);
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
    if parsed.positionals() == ["index"]
        && parsed
            .flags()
            .iter()
            .any(|(name, _)| *name == "python-workspace-preview")
    {
        if !parsed.duplicate_flags().is_empty()
            || !parsed.flag_bool("python-workspace-preview")
            || !parsed.flag_bool("record")
            || !parsed.flag_bool("json")
            || parsed.flags().iter().any(|(name, _)| {
                !matches!(
                    *name,
                    "root" | "json" | "record" | "python-workspace-preview"
                )
            })
        {
            return Some(refuse(
                "expected first Python workspace recording with --record --json",
            ));
        }
        let anchor = match parsed.flag_string("root") {
            Some(root) if !root.is_empty() && !root.starts_with('-') => {
                FirstIndexWorkspace::from_root(Path::new(root))
            }
            None if !parsed.flags().iter().any(|(name, _)| *name == "root") => {
                FirstIndexWorkspace::from_current_dir()
            }
            _ => return Some(refuse("invalid Python workspace root")),
        };
        return Some(match anchor {
            Ok(anchor) => index_and_record_workspace(
                &anchor,
                true,
                crate::index_read::PythonWorkspaceRecordTime::Indexed,
                |_| Ok(()),
            ),
            Err(error) => refuse(&error.to_string()),
        });
    }
    if parsed.positionals() != ["index"]
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "workers" | "record"))
    {
        return None;
    }
    let anchor = match parsed.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => {
            FirstIndexWorkspace::from_root(Path::new(root))
        }
        None if !parsed.flags().iter().any(|(name, _)| *name == "root") => {
            FirstIndexWorkspace::from_current_dir()
        }
        _ => return None,
    }
    .ok()?;
    let root = anchor.root_path();
    let config = python_index_config(root).ok()?;
    if !strict_config(&config) {
        return None;
    }
    #[cfg(any(
        all(unix, feature = "python-workspace-unflagged-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-workspace-unflagged-preview"
        )
    ))]
    if parsed.flag_bool("record")
        && parsed.flags().iter().all(|(name, value)| {
            *name == "root"
                || matches!(*name, "record" | "json")
                    && *value == semctx_cli_args::FlagValue::Present
                || *name == "workers" && *value == semctx_cli_args::FlagValue::Text("1")
        })
    {
        #[cfg(unix)]
        {
            let json = parsed.flag_bool("json");
            if let Ok(links) = semctx_verification_state_native::capture_clean_doc_links(root) {
                return Some(semctx_python_extract::with_workspace_extraction_reuse(
                    || index_and_record_workspace_with_docs_links(&anchor, json, &links),
                ));
            }
            if workspace_manifest_present(root) {
                return Some(semctx_python_extract::with_workspace_extraction_reuse(
                    || {
                        index_and_record_workspace(
                            &anchor,
                            json,
                            crate::index_read::PythonWorkspaceRecordTime::Verified,
                            |_| Ok(()),
                        )
                    },
                ));
            }
        }
        #[cfg(windows)]
        if workspace_manifest_present(root) {
            let json = parsed.flag_bool("json");
            match fs::symlink_metadata(root.join(".semctx/semctx.db")) {
                Ok(_) => return Some(repeat_clean_windows_workspace_record(&anchor, json)),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Some(refuse(&error.to_string())),
            }
            return Some(index_and_record_workspace(
                &anchor,
                json,
                crate::index_read::PythonWorkspaceRecordTime::Indexed,
                |_| Ok(()),
            ));
        }
    }
    #[cfg(any(
        all(unix, feature = "python-index-first-record-preview"),
        all(windows, feature = "python-index-windows-first-record-proof")
    ))]
    if parsed.flag_bool("record") && !parsed.flags().iter().any(|(name, _)| *name == "workers") {
        return Some(index_and_record(&anchor, parsed.flag_bool("json")));
    }
    if parsed.flags().iter().any(|(name, _)| *name == "record") {
        return Some(refuse(
            "verification recording is outside the Python index preview",
        ));
    }
    if parsed.flags().iter().any(|(name, _)| *name == "workers")
        && parsed.flag_string("workers") != Some("1")
    {
        return Some(refuse("the Python index preview supports one worker"));
    }
    let json = parsed.flag_bool("json");
    let default_base = if json {
        String::new()
    } else {
        crate::index_record::default_branch_base(root)?
    };
    let existing = match fs::symlink_metadata(root.join(".semctx/semctx.db")) {
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Some(refuse(&error.to_string())),
    };
    let result = if existing {
        rewrite(&anchor)
    } else {
        write(&anchor).map(|payload| (payload, false))
    };
    Some(match result {
        Ok((payload, stale_baseline)) => crate::index_record::Outcome::Indexed {
            payload,
            json,
            stale_baseline,
            default_base,
        }
        .write(),
        Err(error) => refuse(&error.to_string()),
    })
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn index_and_record(anchor: &FirstIndexWorkspace, json: bool) -> i32 {
    let root = anchor.root_path();
    #[cfg(all(windows, feature = "native-only"))]
    let capture = || {
        semctx_verification_state_native::capture_clean_git_state(root)
            .map(|state| (state, Vec::new()))
            .or_else(|_| semctx_verification_state_native::capture_dirty_git_observation(root))
    };
    #[cfg(not(all(windows, feature = "native-only")))]
    let capture = || capture_recovery_git(root);
    let before = match capture() {
        Ok(before) => before,
        Err(error) => return refuse(&error.to_string()),
    };
    let existing = match fs::symlink_metadata(root.join(".semctx/semctx.db")) {
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return refuse(&error.to_string()),
    };
    if existing {
        #[cfg(windows)]
        return repeat_current_record(anchor, &before, json);
        #[cfg(unix)]
        return match recover_prior(anchor, &before) {
            Ok((payload, verification)) => finish_recovery(root, payload, Ok(verification), json),
            Err(PriorRecoveryError::BeforeRebuild(error)) => refuse(&error.to_string()),
            Err(PriorRecoveryError::AfterRebuild(error)) => {
                crate::index_record::Outcome::Rebuilt(error.to_string()).write()
            }
        };
    }
    if !before.1.is_empty() {
        return refuse("first Python evidence requires a clean working tree");
    }
    let payload = match write(anchor) {
        Ok(payload) => payload,
        Err(error) => return refuse(&error.to_string()),
    };
    let computed = crate::verify_clean::record_first_python_index_verification(
        anchor,
        &before,
        &payload["freshnessSeal"],
    );
    finish_recovery(root, payload, computed, json)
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
fn index_and_record_workspace(
    anchor: &FirstIndexWorkspace,
    json: bool,
    #[cfg_attr(windows, allow(unused_variables))]
    record_time: crate::index_read::PythonWorkspaceRecordTime,
    revalidate_staged: impl FnOnce(&Path) -> Result<(), Box<dyn Error>>,
) -> i32 {
    let root = anchor.root_path();
    let clean = semctx_verification_state_native::capture_clean_git_state(root);
    #[cfg(unix)]
    match fs::symlink_metadata(root.join(".semctx/semctx.db")) {
        Ok(_) => {
            let before = match clean
                .map(|state| (state, Vec::new()))
                .or_else(|_| semctx_verification_state_native::capture_dirty_git_observation(root))
            {
                Ok(before) => before,
                Err(error) => return refuse(&error.to_string()),
            };
            let rebuilt = if before.1.is_empty() {
                rebuild_current_workspace_record(anchor, &before, record_time).map(
                    |(payload, prior)| (payload, prior, WorkspaceRebuildBaseline::HistoricalPass),
                )
            } else {
                rebuild_dirty_workspace_record(anchor, &before, record_time)
            };
            return match rebuilt {
                Ok((payload, prior, prior_kind)) => {
                    let verified = crate::verify_clean::replace_current_workspace_record(
                        anchor,
                        &before,
                        &payload["freshnessSeal"],
                        &prior,
                        prior_kind,
                        revalidate_staged,
                    );
                    finish_recovery(root, payload, verified, json)
                }
                Err(error) => refuse(&error.to_string()),
            };
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return refuse(&error.to_string()),
    }
    let before = match clean {
        Ok(state) => (state, Vec::new()),
        Err(error) => return refuse(&error.to_string()),
    };
    let payload = match write_with(anchor, reconstruct_workspace) {
        Ok(payload) => payload,
        Err(error) => return refuse(&error.to_string()),
    };
    let computed = crate::verify_clean::record_first_python_workspace_verification(
        anchor,
        &before,
        &payload["freshnessSeal"],
        revalidate_staged,
    );
    finish_recovery(root, payload, computed, json)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
fn index_and_record_workspace_with_docs_links(
    anchor: &FirstIndexWorkspace,
    json: bool,
    links: &semctx_verification_state_native::CleanDocLinks,
) -> i32 {
    let root = anchor.root_path();
    match fs::symlink_metadata(root.join(".semctx/semctx.db")) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return first_workspace_record_with_docs_links(anchor, json, links);
        }
        Err(error) => return refuse(&error.to_string()),
        Ok(_) => {}
    }
    let before = (links.git_state().clone(), Vec::new());
    let rebuilt = rebuild_current_workspace_record_with(
        anchor,
        &before,
        reconstruct_workspace_with_docs_links,
        |version, prior| {
            crate::index_read::observe_linked_python_workspace(
                anchor,
                version,
                prior,
                crate::index_read::PythonWorkspaceRecordTime::LinkedRepeat,
                links,
            )
        },
        || Ok(links.revalidate_names()?),
    );
    let (payload, prior) = match rebuilt {
        Ok(rebuilt) => rebuilt,
        Err(error) => return refuse(&error.to_string()),
    };
    let computed = crate::verify_clean::replace_python_workspace_with_docs_links(
        anchor,
        &before,
        &payload["freshnessSeal"],
        &prior,
        links,
        |_| Ok(()),
    );
    finish_recovery(root, payload, computed, json)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
fn first_workspace_record_with_docs_links(
    anchor: &FirstIndexWorkspace,
    json: bool,
    links: &semctx_verification_state_native::CleanDocLinks,
) -> i32 {
    let root = anchor.root_path();
    let before = (links.git_state().clone(), Vec::new());
    let payload =
        match write_with_fence(anchor, reconstruct_workspace_with_docs_links, |observed| {
            validate_linked_first_fence(observed, links)
        }) {
            Ok(payload) => payload,
            Err(error) => return refuse(&error.to_string()),
        };
    let computed = crate::verify_clean::record_first_python_workspace_with_docs_links(
        anchor,
        &before,
        &payload["freshnessSeal"],
        links,
        |_| Ok(()),
    );
    finish_recovery(root, payload, computed, json)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
fn validate_linked_first_fence(
    observed: &InputObservation,
    links: &semctx_verification_state_native::CleanDocLinks,
) -> Result<(), Box<dyn Error>> {
    if &observed.git != links.git_state() {
        return Err("tracked docs link generation changed".into());
    }
    links.revalidate_names()?;
    Ok(())
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
fn repeat_clean_windows_workspace_record(anchor: &FirstIndexWorkspace, json: bool) -> i32 {
    let root = anchor.root_path();
    let rebuild = || -> Result<_, Box<dyn Error>> {
        let version = crate::index_read::tool_version().ok_or("missing tool version")?;
        let before = (
            semctx_verification_state_native::capture_clean_git_state(root)?,
            Vec::new(),
        );
        let prior = semctx_verification_state_native::capture_baseline(root)?;
        let (bound, git) = crate::index_read::observe_held_clean_windows_python_workspace(
            anchor, &version, &prior,
        )?;
        prior.revalidate(root)?;
        let replacement =
            prepare_replacement_with(root, &before, || prepare_index(root, reconstruct_workspace))?;
        let previous_time = bound.status["freshnessSeal"]["indexedAt"]
            .as_str()
            .ok_or("missing prior Python index time")?;
        let (expected, observed) = reconstruct_workspace(root, previous_time, &version)?;
        if git != before.0
            || observed.git != before.0
            || expected.seal != bound.status["freshnessSeal"]
        {
            return Err("workspace changed before rebuilding its recorded index".into());
        }
        validate_workspace_generation(
            replacement.prior.metadata(),
            replacement.prior.raw_repository_rows()?,
            &expected,
        )?;
        let payload = replacement.publish_checked(anchor, &before, || {
            prior.revalidate(root)?;
            Ok(())
        })?;
        Ok((payload, prior, before))
    };
    let (payload, prior, before) = match rebuild() {
        Ok(rebuilt) => rebuilt,
        Err(error) => return refuse(&error.to_string()),
    };
    let recorded = crate::verify_clean::replace_clean_windows_python_workspace_record(
        anchor,
        &before,
        &payload["freshnessSeal"],
        &prior,
    );
    finish_recovery(root, payload, recorded, json)
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
fn rebuild_current_workspace_record(
    anchor: &FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    clock: crate::index_read::PythonWorkspaceRecordTime,
) -> Result<(Value, semctx_verification_state_native::PriorBaseline), Box<dyn Error>> {
    rebuild_current_workspace_record_with(
        anchor,
        before,
        reconstruct_workspace,
        |version, prior| {
            crate::index_read::observe_clean_python_workspace(anchor, version, prior, clock)
        },
        || Ok(()),
    )
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
fn rebuild_current_workspace_record_with(
    anchor: &FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    reconstruct: Reconstruct,
    observe_incumbent: impl FnOnce(
        &str,
        &semctx_verification_state_native::PriorBaseline,
    ) -> Result<
        (crate::index_read::RecordedPythonWorkspace, Value),
        Box<dyn Error>,
    >,
    fence: impl FnOnce() -> Result<(), Box<dyn Error>>,
) -> Result<(Value, semctx_verification_state_native::PriorBaseline), Box<dyn Error>> {
    let root = anchor.root_path();
    let version = crate::index_read::tool_version().ok_or("missing tool version")?;
    let prior = semctx_verification_state_native::capture_baseline(root)?;
    let (bound, verified_git) = observe_incumbent(&version, &prior)?;
    prior.revalidate(root)?;
    let replacement = prepare_replacement_with(root, before, || prepare_index(root, reconstruct))?;
    let indexed: semctx_index_publication::IndexedInputs = serde_json::from_str(
        replacement
            .prior
            .metadata()
            .get("control_index_snapshot_v1")
            .ok_or("missing prior control index")?,
    )?;
    let (original, observed) = reconstruct(root, &indexed.captured_at, &version)?;
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    if observed.captures_docs_links()
        && replacement.report["freshnessSeal"]["indexedAt"]
            .as_str()
            .is_none_or(|value| value < indexed.captured_at.as_str())
    {
        return Err("linked Python workspace index time moved backwards".into());
    }
    if observed.captures_docs_links() {
        validate_workspace_generation(
            replacement.prior.metadata(),
            replacement.prior.raw_repository_rows()?,
            &original,
        )?;
    } else {
        validate_bound_generation(&replacement.prior, &original)?;
    }
    if observed.git != before.0
        || verified_git != before.0
        || original.seal != bound.status["freshnessSeal"]
    {
        return Err("workspace changed before rebuilding its recorded index".into());
    }
    let payload = replacement.publish_checked(anchor, before, || {
        if prior.revalidate(root).is_err() {
            return Err("verification baseline changed before Python index replacement".into());
        }
        fence()
    })?;
    Ok((payload, prior))
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
fn rebuild_dirty_workspace_record(
    anchor: &FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    clock: crate::index_read::PythonWorkspaceRecordTime,
) -> Result<
    (
        Value,
        semctx_verification_state_native::PriorBaseline,
        WorkspaceRebuildBaseline,
    ),
    Box<dyn Error>,
> {
    let root = anchor.root_path();
    let prior = semctx_verification_state_native::capture_baseline(root)?;
    let replacement = prepare_replacement_with(root, before, || {
        prepare_index(root, reconstruct_workspace_replacement)
    })?;
    if replacement.observed.replacement_patch() != Some(&before.1) {
        return Err("workspace diff changed before rebuilding its recorded index".into());
    }
    #[cfg(not(feature = "python-workspace-unflagged-preview"))]
    let _ = clock;
    let prior_kind = WorkspaceRebuildBaseline::HistoricalPass;
    #[cfg(feature = "python-workspace-unflagged-preview")]
    let prior_kind = if matches!(
        clock,
        crate::index_read::PythonWorkspaceRecordTime::Verified
    ) && serde_json::from_slice::<Value>(prior.bytes())?["verdict"] == "BLOCK"
    {
        WorkspaceRebuildBaseline::CurrentBlock
    } else {
        prior_kind
    };
    require_workspace_preimage_index(root, &prior, &replacement, prior_kind)?;
    let payload = replacement.publish(anchor, before, || prior.revalidate(root).is_ok())?;
    Ok((payload, prior, prior_kind))
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
fn repeat_current_record(
    anchor: &FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    json: bool,
) -> i32 {
    let root = anchor.root_path();
    let (payload, prior) = match rebuild_current_record(anchor, before) {
        Ok(rebuilt) => rebuilt,
        Err(error) => return refuse(&error.to_string()),
    };
    let computed = crate::verify_clean::replace_current_python_index_verification(
        anchor,
        before,
        &payload["freshnessSeal"],
        &prior,
        || Ok(()),
    );
    finish_recovery(root, payload, computed, json)
}

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
fn rebuild_current_record(
    anchor: &FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
) -> Result<(Value, semctx_verification_state_native::PriorBaseline), Box<dyn Error>> {
    let root = anchor.root_path();
    let prior = semctx_verification_state_native::capture_baseline(root)?;
    #[cfg(feature = "native-only")]
    if !before.1.is_empty() {
        let replacement = prepare_replacement_with(root, before, || {
            prepare_index(root, reconstruct_windows_dirty_recorded)
        })?;
        let version = replacement.report["freshnessSeal"]["toolVersion"]
            .as_str()
            .ok_or("missing tool version")?;
        let historical =
            semctx_verification_state_native::reconstruct_checked_out_clean_git_state(root)?;
        let indexed_at = replacement
            .prior
            .metadata()
            .get("indexed_at")
            .ok_or("missing prior Python index time")?;
        let input = json!({
            "before": historical, "after": historical,
            "analyzedSourceHash": historical["analyzedSourceHash"],
            "verdict": "PASS", "recordedAt": indexed_at,
        });
        if semctx_verification_state_native::verification_state_bytes(&input.to_string())?
            != prior.bytes()
        {
            return Err("prior Python verification differs from the canonical clean PASS".into());
        }
        validate_clean_preimage(
            root,
            &prior,
            &replacement.observed,
            &replacement.prior,
            version,
        )?;
        let patch = replacement
            .observed
            .replacement
            .as_ref()
            .ok_or("missing Python replacement")?;
        let head = before.0["headCommit"]
            .as_str()
            .ok_or("missing Python HEAD")?;
        if patch.patch != before.1
            || !crate::index_v2_shared::strict_co_changes(root, &patch.paths, head)
                .ok_or("cannot observe Python change history")?
                .is_empty()
            || semctx_verify_diff::compute_verified_python_replacement(
                &patch.patch,
                &replacement.observed.analyzed["rows"],
                &replacement.observed.configuration()?,
                &[],
            )?
            .report["verdict"]
                != "WARN"
        {
            return Err("unsupported Python replacement verification scope".into());
        }
        replacement.observed.revalidate(root)?;
        prior.revalidate(root)?;
        let payload = replacement.publish(anchor, before, || prior.revalidate(root).is_ok())?;
        return Ok((payload, prior));
    }
    if !before.1.is_empty() {
        return Err("repeated Python evidence requires a clean working tree".into());
    }
    let replacement = prepare_replacement(root, before)?;
    let prior_clock = replacement
        .prior
        .metadata()
        .get("indexed_at")
        .ok_or("missing prior Python index time")?;
    let version = replacement.report["freshnessSeal"]["toolVersion"]
        .as_str()
        .ok_or("missing tool version")?;
    let (old, observed) = reconstruct(root, prior_clock, version)?;
    if observed.git != before.0 {
        return Err("Git changed before binding the current Python index".into());
    }
    validate_bound_generation(&replacement.prior, &old)?;
    crate::verify_clean::require_current_python_index_verification(
        anchor, before, &old.seal, &prior,
    )?;
    let payload = replacement.publish(anchor, before, || prior.revalidate(root).is_ok())?;
    Ok((payload, prior))
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn finish_recovery(
    root: &Path,
    mut payload: Value,
    computed: Result<semctx_verify_diff::LegacyVerification, Box<dyn Error>>,
    json: bool,
) -> i32 {
    match computed {
        Ok(computation) => {
            payload["verification"] = json!({"recorded":true, "report":computation.report});
            crate::index_record::Outcome::Recorded {
                payload,
                destination: root.join(".semctx").join("verification-state.json"),
                json,
            }
            .write()
        }
        Err(error) => crate::index_record::Outcome::Rebuilt(error.to_string()).write(),
    }
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
enum PriorRecoveryError {
    BeforeRebuild(Box<dyn Error>),
    AfterRebuild(Box<dyn Error>),
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
fn recover_prior(
    anchor: &FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
) -> Result<(Value, semctx_verify_diff::LegacyVerification), PriorRecoveryError> {
    use PriorRecoveryError::{AfterRebuild, BeforeRebuild};
    let root = anchor.root_path();
    let rebuild = || -> Result<_, Box<dyn Error>> {
        let prior = semctx_verification_state_native::capture_baseline(root)?;
        let replacement = prepare_replacement(root, before)?;
        if before.1.is_empty() {
            require_previous_clean_index(root, &prior, before, &replacement)?;
        } else {
            require_clean_preimage_index(root, &prior, &replacement)?;
        }
        let payload = replacement.publish(anchor, before, || {
            semctx_verification_state_native::capture_baseline(root)
                .is_ok_and(|current| current.bytes() == prior.bytes())
        })?;
        Ok((payload, prior))
    };
    let (payload, prior) = rebuild().map_err(BeforeRebuild)?;
    let computation = crate::verify_clean::record_prior_python_index_verification(
        anchor,
        before,
        &payload["freshnessSeal"],
        &prior,
    )
    .map_err(AfterRebuild)?;
    Ok((payload, computation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use semctx_index_write::{IndexSnapshot, initialize_pristine_index};

    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    fn replace_docs_directory(root: &Path, temporary: &Path) -> std::io::Result<()> {
        fs::rename(root.join("docs"), temporary.join("retired"))?;
        fs::create_dir(root.join("docs"))?;
        std::os::unix::fs::symlink("../README.md", root.join("docs/index.md"))
    }

    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    fn assert_linked_read_rejects_late_database_change(
        case: &str,
        anchor: &FirstIndexWorkspace,
        links: &semctx_verification_state_native::CleanDocLinks,
    ) {
        use std::os::unix::fs::MetadataExt;

        assert_eq!(
            first_workspace_record_with_docs_links(anchor, true, links),
            0
        );
        let root = anchor.root_path();
        let db = root.join(".semctx/semctx.db");
        let v3 = root.join(".semctx/verification-state.json");
        let before_state = fs::read(&v3).unwrap();
        let before_db = fs::read(&db).unwrap();
        let before_inode = fs::metadata(&db).unwrap().ino();
        let baseline = semctx_verification_state_native::capture_baseline(root).unwrap();
        let version = crate::index_read::tool_version().unwrap();
        let edit = (case == "docs-link-read-edit").then(|| {
            let incumbent = semctx_index_write::capture_index_generation(&db).unwrap();
            let (mut replacement, _) = reconstruct_workspace_with_docs_links(
                root,
                &incumbent.metadata()["indexed_at"],
                &version,
            )
            .unwrap();
            replacement.rows["graph"]["nodes"][0]["name"] = json!("foreign edit");
            replacement.rows["metadata"] = serde_json::to_value(replacement.metadata).unwrap();
            let replacement: semctx_index_write::IndexSnapshot =
                serde_json::from_value(replacement.rows).unwrap();
            (incumbent, replacement)
        });
        let mut mutation = None;
        let result = crate::index_read::observe_clean_python_workspace_with(
            anchor,
            &version,
            &baseline,
            crate::index_read::PythonWorkspaceRecordTime::Indexed,
            reconstruct_workspace_with_docs_links,
            |observed| {
                observed.revalidate_local(root)?;
                links.revalidate_names()?;
                if let Some((incumbent, replacement)) = edit {
                    semctx_index_write::replace_index_generation(&db, &incumbent, &replacement)?;
                    assert_eq!(fs::metadata(&db)?.ino(), before_inode);
                    assert_ne!(fs::read(&db)?, before_db);
                } else {
                    let replacement = db.with_extension("replacement");
                    fs::write(&replacement, &before_db)?;
                    fs::rename(replacement, &db)?;
                    assert_ne!(fs::metadata(&db)?.ino(), before_inode);
                }
                mutation = Some((fs::metadata(&db)?.ino(), fs::read(&db)?));
                Ok(())
            },
        );
        let (after_inode, after_bytes) = mutation.expect("database mutated at the final callback");
        assert!(
            result.is_err_and(|error| error.to_string().contains("immutable generation capture")),
            "{case}"
        );
        assert_eq!(fs::metadata(&db).unwrap().ino(), after_inode, "{case}");
        assert_eq!(fs::read(&db).unwrap(), after_bytes, "{case}");
        assert_eq!(fs::read(v3).unwrap(), before_state, "{case}");
    }

    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    fn assert_linked_repeat_fence(
        case: &str,
        anchor: &FirstIndexWorkspace,
        links: &semctx_verification_state_native::CleanDocLinks,
        temporary: &Path,
    ) {
        use std::os::unix::fs::MetadataExt;

        assert_eq!(
            first_workspace_record_with_docs_links(anchor, true, links),
            0
        );
        let root = anchor.root_path();
        let db = root.join(".semctx/semctx.db");
        let v3 = root.join(".semctx/verification-state.json");
        let before_state = fs::read(&v3).unwrap();
        let before_db = fs::read(&db).unwrap();
        let before = (links.git_state().clone(), Vec::new());
        let mut sql_fence = false;
        let rebuilt = rebuild_current_workspace_record_with(
            anchor,
            &before,
            reconstruct_workspace_with_docs_links,
            |version, prior| {
                crate::index_read::observe_linked_python_workspace(
                    anchor,
                    version,
                    prior,
                    crate::index_read::PythonWorkspaceRecordTime::LinkedRepeat,
                    links,
                )
            },
            || {
                sql_fence = true;
                if case == "docs-link-repeat-sql" {
                    replace_docs_directory(root, temporary)?;
                }
                Ok(links.revalidate_names()?)
            },
        );
        assert!(sql_fence, "{case}");
        if case == "docs-link-repeat-sql" {
            assert!(
                rebuilt.is_err_and(|error| error.to_string().contains("docs link")),
                "{case}"
            );
            assert_eq!(fs::read(&db).unwrap(), before_db, "{case}");
            assert_eq!(fs::read(&v3).unwrap(), before_state, "{case}");
            return;
        }
        let (payload, prior) = rebuilt.unwrap();
        let committed_db = fs::read(&db).unwrap();
        assert_ne!(committed_db, before_db, "{case}");
        let committed_inode = fs::metadata(&db).unwrap().ino();
        let mut injected_inode = None;
        let result = crate::verify_clean::replace_python_workspace_with_docs_links(
            anchor,
            &before,
            &payload["freshnessSeal"],
            &prior,
            links,
            |_| {
                let staged = fs::read_dir(root.join(".semctx"))?
                    .filter_map(Result::ok)
                    .any(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".verification-state-")
                    });
                assert!(staged);
                let replacement = db.with_extension("replacement");
                fs::write(&replacement, &committed_db)?;
                fs::rename(replacement, &db)?;
                let inode = fs::metadata(&db)?.ino();
                assert_ne!(inode, committed_inode);
                injected_inode = Some(inode);
                Ok(())
            },
        );
        assert!(
            result.is_err_and(|error| error.to_string().contains("immutable generation capture")),
            "{case}"
        );
        assert_eq!(
            fs::metadata(&db).unwrap().ino(),
            injected_inode.unwrap(),
            "{case}"
        );
        assert_eq!(fs::read(&db).unwrap(), committed_db, "{case}");
        assert_eq!(fs::read(&v3).unwrap(), before_state, "{case}");
    }

    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    fn assert_linked_workspace_fence(case: &str, anchor: &FirstIndexWorkspace, temporary: &Path) {
        let root = anchor.root_path();
        let workspace = root.join(".semctx");
        let database = workspace.join("semctx.db");
        let baseline = workspace.join("verification-state.json");
        let links = semctx_verification_state_native::capture_clean_doc_links(root).unwrap();
        if case.starts_with("docs-link-repeat-") {
            assert_linked_repeat_fence(case, anchor, &links, temporary);
            return;
        }
        if case.starts_with("docs-link-read-") {
            assert_linked_read_rejects_late_database_change(case, anchor, &links);
            return;
        }
        if case == "docs-link-v3-rename" {
            let payload =
                write_with_fence(anchor, reconstruct_workspace_with_docs_links, |observed| {
                    validate_linked_first_fence(observed, &links)
                })
                .unwrap();
            let checkpoint = fs::read(&database).unwrap();
            let before = (links.git_state().clone(), Vec::new());
            let result = crate::verify_clean::record_first_python_workspace_with_docs_links(
                anchor,
                &before,
                &payload["freshnessSeal"],
                &links,
                |_| {
                    let staged = fs::read_dir(&workspace)?
                        .filter_map(Result::ok)
                        .any(|entry| {
                            entry
                                .file_name()
                                .to_string_lossy()
                                .starts_with(".verification-state-")
                        });
                    assert!(staged);
                    Ok(replace_docs_directory(root, temporary)?)
                },
            );
            assert!(
                result.is_err_and(|error| error.to_string().contains("docs link")),
                "{case}"
            );
            assert_eq!(fs::read(&database).unwrap(), checkpoint, "{case}");
            assert!(!baseline.exists(), "{case}");
            assert_eq!(fs::read_dir(&workspace).unwrap().count(), 2, "{case}");
            return;
        }
        let result = write_with_fence(anchor, reconstruct_workspace_with_docs_links, |observed| {
            if case == "docs-link-rename" {
                replace_docs_directory(root, temporary)?;
            } else {
                let path = root.join("docs/index.md");
                fs::remove_file(&path)?;
                std::os::unix::fs::symlink("../pyproject.toml", path)?;
            }
            validate_linked_first_fence(observed, &links)
        });
        assert!(
            result.is_err_and(|error| error.to_string().contains("docs link")),
            "{case}"
        );
        assert!(!database.exists(), "{case}");
        assert!(!baseline.exists(), "{case}");
        assert_eq!(fs::read_dir(&workspace).unwrap().count(), 1, "{case}");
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
    #[test]
    fn workspace_first_revalidates_after_staging() {
        let cases = ["manifest", "source", "excluded", "sidecar", "conflict"];
        let repeat_cases = ["repeat", "dirty-repeat", "dirty-metadata"];
        let linked_cases = [
            "docs-link-rename",
            "docs-link-retarget",
            "docs-link-v3-rename",
            "docs-link-read-edit",
            "docs-link-read-replacement",
            "docs-link-repeat-sql",
            "docs-link-repeat-v3",
        ]
        .into_iter()
        .filter(|_| cfg!(all(unix, feature = "python-workspace-unflagged-preview")));
        let standalone_case = [
            "local-git-exclude",
            "standalone-source",
            "standalone-index",
            "standalone-dirty",
            "standalone-stale",
            "standalone-repeat-stale",
        ]
        .into_iter()
        .filter(|_| cfg!(all(unix, feature = "python-workspace-unflagged-preview")));
        for case in cases
            .into_iter()
            .chain(repeat_cases.into_iter().filter(|_| cfg!(unix)))
            .chain(standalone_case)
            .chain(linked_cases)
        {
            let temporary = tempfile::tempdir().unwrap();
            use std::collections::BTreeSet;
            let root = temporary.path().join("fixture");
            let workspace = root.join(".semctx");
            fs::create_dir_all(&workspace).unwrap();
            fs::write(workspace.join("config.json"), json!({
                "version":2, "selectionMode":"globs-v1", "languages":{"python":"on"}, "include":["**/*.py"],
                "exclude":[], "docsDirs":[], "migrationsDirs":[], "testGlobs":[], "semanticProvider":"none",
                "blockingRules":[],
            }).to_string()).unwrap();
            let manifest = root.join("pyproject.toml");
            let source = root.join("fixture.py");
            let excluded = root.join("README.md");
            fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
            fs::write(&manifest, "[project]\nname = \"fixture\"\n").unwrap();
            fs::write(&source, "def selected(value):\n    return value\n").unwrap();
            fs::write(&excluded, "# Outside the Python selection\n").unwrap();
            let hooks = temporary.path().join("disabled-hooks");
            fs::create_dir(&hooks).unwrap();
            let git = |args: &[&str]| {
                let output = std::process::Command::new("git")
                    .current_dir(&root)
                    .args([
                        "-c",
                        &format!("core.hooksPath={}", hooks.display()),
                        "-c",
                        "commit.gpgsign=false",
                    ])
                    .args(args)
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{args:?}: {output:?}");
            };
            git(&["init", "-qb", "main"]);
            git(&["config", "core.autocrlf", "false"]);
            git(&[
                "add",
                "-f",
                "--",
                ".gitignore",
                "pyproject.toml",
                "fixture.py",
                "README.md",
            ]);
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            if case.starts_with("docs-link-") {
                fs::create_dir(root.join("docs")).unwrap();
                std::os::unix::fs::symlink("../README.md", root.join("docs/index.md")).unwrap();
                git(&["add", "-f", "--", "docs/index.md"]);
            }
            git(&[
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "user.name=Fixture",
                "commit",
                "-qm",
                "fixture",
            ]);
            let anchor = FirstIndexWorkspace::from_root(&root).unwrap();
            let database = workspace.join("semctx.db");
            let baseline = workspace.join("verification-state.json");
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            if case.starts_with("docs-link-") {
                assert_linked_workspace_fence(case, &anchor, temporary.path());
                continue;
            }
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            if case == "local-git-exclude" {
                git(&["rm", "--", ".gitignore"]);
                git(&[
                    "-c",
                    "user.email=fixture@example.test",
                    "-c",
                    "user.name=Fixture",
                    "commit",
                    "-qm",
                    "exclude workspace locally",
                ]);
                let exclude = root.join(".git/info/exclude");
                fs::write(&exclude, "/.semctx/\n").unwrap();
                let (observed, _, snapshot) =
                    prepare_index(anchor.root_path(), reconstruct_workspace).unwrap();
                let before = fs::read(&workspace.join("config.json")).unwrap();
                let result = anchor.publish_first_if(&snapshot, |_| {
                    fs::write(
                        &exclude,
                        "/.semctx/\n# drift during staged SQLite publication\n",
                    )?;
                    observed.revalidate(anchor.root_path())
                });
                assert!(
                    result.is_err_and(|error| error
                        .to_string()
                        .contains("local Git exclusion changed"))
                );
                assert_eq!(
                    fs::read_dir(&workspace)
                        .unwrap()
                        .map(|entry| entry.unwrap().file_name())
                        .collect::<Vec<_>>(),
                    [std::ffi::OsString::from("config.json")],
                );
                assert_eq!(fs::read(workspace.join("config.json")).unwrap(), before);
                continue;
            }
            let incumbent = matches!(
                case,
                "repeat"
                    | "dirty-repeat"
                    | "dirty-metadata"
                    | "standalone-source"
                    | "standalone-index"
                    | "standalone-dirty"
                    | "standalone-stale"
                    | "standalone-repeat-stale"
            )
            .then(|| {
                assert_eq!(
                    index_and_record_workspace(
                        &anchor,
                        true,
                        crate::index_read::PythonWorkspaceRecordTime::Indexed,
                        |_| Ok(())
                    ),
                    0
                );
                if matches!(case, "dirty-repeat" | "dirty-metadata") {
                    fs::write(&source, "def selected(value):\n    return int(value)\n").unwrap();
                }
                #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
                if matches!(case, "standalone-stale" | "standalone-repeat-stale") {
                    fs::write(&source, "def selected(value):\n    return int(value)\n").unwrap();
                }
                #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
                if case == "standalone-dirty" {
                    fs::write(&source, "def selected(value):\n    return int(value)\n").unwrap();
                    let result = semctx_python_extract::with_workspace_extraction_reuse(|| {
                        index_and_record_workspace(
                            &anchor,
                            true,
                            crate::index_read::PythonWorkspaceRecordTime::Indexed,
                            |_| Ok(()),
                        )
                    });
                    assert_eq!(result, 0);
                    let v3: Value = serde_json::from_slice(&fs::read(&baseline).unwrap()).unwrap();
                    assert_eq!(v3["verdict"], "WARN");
                }
                #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
                if case == "standalone-repeat-stale" {
                    let version = crate::index_read::tool_version().unwrap();
                    let first = semctx_python_extract::with_workspace_extraction_reuse(|| {
                        crate::verify_clean::record_profiled_workspace(
                            &anchor,
                            &version,
                            true,
                            || Ok(()),
                        )
                    });
                    assert!(matches!(
                        first,
                        Some(crate::verify_clean::Outcome::Report { exit: 3, .. })
                    ));
                }
                fs::read(&baseline).unwrap()
            });
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            if case.starts_with("standalone-") {
                use crate::verify_clean::{Outcome, record_profiled_workspace};
                use std::os::unix::fs::MetadataExt;

                let database_before = fs::read(&database).unwrap();
                let stamp = fs::metadata(&baseline).unwrap();
                let version = crate::index_read::tool_version().unwrap();
                let changed =
                    semctx_python_extract::with_workspace_extraction_reuse(|| {
                        record_profiled_workspace(&anchor, &version, true, || {
                            assert!(fs::read_dir(&workspace)?.filter_map(Result::ok).any(
                                |entry| {
                                    entry
                                        .file_name()
                                        .to_string_lossy()
                                        .starts_with(".verification-state-")
                                }
                            ));
                            if matches!(
                                case,
                                "standalone-source"
                                    | "standalone-dirty"
                                    | "standalone-stale"
                                    | "standalone-repeat-stale"
                            ) {
                                fs::write(&source, "def selected(value):\n    return False\n")
                            } else {
                                let replacement = temporary.path().join("replacement.db");
                                fs::write(&replacement, &database_before)?;
                                fs::rename(replacement, &database)
                            }
                        })
                    });
                assert!(matches!(changed, Some(Outcome::WriteFailed(_))));
                let after = fs::metadata(&baseline).unwrap();
                assert_eq!((after.dev(), after.ino()), (stamp.dev(), stamp.ino()));
                assert_eq!(fs::read(&baseline).ok(), incumbent);
                assert_eq!(fs::read(&database).unwrap(), database_before);
                if matches!(
                    case,
                    "standalone-source"
                        | "standalone-dirty"
                        | "standalone-stale"
                        | "standalone-repeat-stale"
                ) {
                    assert_eq!(
                        fs::read(&source).unwrap(),
                        b"def selected(value):\n    return False\n"
                    );
                }
                assert_eq!(
                    fs::read_dir(&workspace)
                        .unwrap()
                        .filter_map(Result::ok)
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect::<BTreeSet<_>>(),
                    BTreeSet::from([
                        "config.json".to_owned(),
                        "semctx.db".to_owned(),
                        "verification-state.json".to_owned()
                    ]),
                );
                continue;
            }
            let sidecar = workspace.join("semctx.db-wal");
            let index = root.join(".git").join("index");
            let index_before = fs::read(&index).unwrap();
            let target = match case {
                "manifest" => &manifest,
                "source" | "repeat" | "dirty-repeat" | "dirty-metadata" => &source,
                "excluded" => &excluded,
                "sidecar" => &sidecar,
                "conflict" => &baseline,
                _ => unreachable!(),
            };
            let mut changed = fs::read(target).unwrap_or_default();
            changed.extend_from_slice(b"\n# late verification fixture mutation\n");
            let mut committed = None;
            let mutate = |_: &Path| -> Result<(), Box<dyn Error>> {
                committed = Some(fs::read(&database)?);
                assert_eq!(fs::read(&baseline).ok(), incumbent, "{case}");
                let staging = fs::read_dir(&workspace)?
                    .filter_map(Result::ok)
                    .find(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".verification-state-")
                    })
                    .expect("v3 staged before mutation");
                let v3: Value = serde_json::from_slice(&fs::read(staging.path())?)?;
                assert_eq!(v3["version"], 3, "{case}");
                #[cfg(unix)]
                if case == "dirty-metadata" {
                    let generation = semctx_index_write::capture_index_generation(&database)?;
                    let time = &generation.metadata()["indexed_at"];
                    let version =
                        crate::index_read::tool_version().ok_or("missing tool version")?;
                    let (mut prepared, _) =
                        reconstruct_workspace_replacement(&root, time, &version)?;
                    prepared
                        .metadata
                        .insert("foreign".to_owned(), "staged metadata drift".to_owned());
                    prepared.rows["metadata"] = serde_json::to_value(prepared.metadata)?;
                    let snapshot: semctx_index_write::IndexSnapshot =
                        serde_json::from_value(prepared.rows)?;
                    semctx_index_write::replace_index_generation(
                        &database,
                        &generation,
                        &snapshot,
                    )?;
                    committed = Some(fs::read(&database)?);
                    return Ok(());
                }
                fs::write(target, &changed)?;
                Ok(())
            };
            let record = || {
                index_and_record_workspace(
                    &anchor,
                    true,
                    crate::index_read::PythonWorkspaceRecordTime::Indexed,
                    mutate,
                )
            };
            let result = if cfg!(all(unix, feature = "python-workspace-unflagged-preview")) {
                semctx_python_extract::with_workspace_extraction_reuse(record)
            } else {
                record()
            };
            assert_eq!(result, 1, "{case}");
            assert_eq!(
                fs::read(&database).unwrap(),
                committed.expect("SQLite committed"),
                "{case}"
            );
            if case != "dirty-metadata" {
                assert_eq!(fs::read(target).unwrap(), changed, "{case}");
            }
            assert_eq!(fs::read(&index).unwrap(), index_before, "{case}");
            if let Some(incumbent) = incumbent {
                assert_eq!(fs::read(&baseline).unwrap(), incumbent, "{case}");
            } else {
                assert_eq!(baseline.exists(), case == "conflict", "{case}");
            }
            let files = fs::read_dir(&workspace)
                .unwrap()
                .map(|file| file.unwrap().file_name().into_string().unwrap())
                .collect::<BTreeSet<_>>();
            let mut expected = BTreeSet::from(["config.json".to_owned(), "semctx.db".to_owned()]);
            if matches!(case, "sidecar" | "conflict") {
                expected.insert(target.file_name().unwrap().to_string_lossy().into_owned());
            }
            if matches!(case, "repeat" | "dirty-repeat" | "dirty-metadata") {
                expected.insert("verification-state.json".to_owned());
            }
            assert_eq!(files, expected, "{case}");
        }
    }

    #[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
    #[test]
    fn stale_read_refuses_late_postimage_and_checkpoint_sidecar_changes() {
        let directory = tempfile::tempdir().unwrap();
        let repository = directory.path().join("repository");
        let root = repository.as_path();
        let workspace = root.join(".semctx");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(
            workspace.join("config.json"),
            json!({
                "version": 2, "selectionMode": "globs-v1", "languages": { "python": "on" },
                "include": ["**/*.py"], "exclude": [], "docsDirs": [], "migrationsDirs": [],
                "testGlobs": [], "semanticProvider": "none", "blockingRules": []
            })
            .to_string(),
        )
        .unwrap();
        let python = root.join("fixture.py");
        fs::write(&python, "def selected(value):\n    return value\n").unwrap();
        fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
        };
        git(&["init", "-qb", "main"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&["config", "core.hooksPath", ".semctx/no-hooks"]);
        git(&["add", "-f", "--", ".gitignore", "fixture.py"]);
        git(&[
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "user.name=Fixture",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ]);
        let anchor = FirstIndexWorkspace::from_root(root).unwrap();
        let before = capture_recovery_git(anchor.root_path()).unwrap();
        let payload = write(&anchor).unwrap();
        crate::verify_clean::record_first_python_index_verification(
            &anchor,
            &before,
            &payload["freshnessSeal"],
        )
        .unwrap();
        let baseline = workspace.join("verification-state.json");
        let database = workspace.join("semctx.db");
        let prior = fs::read(&baseline).unwrap();
        let indexed = fs::read(&database).unwrap();
        let original = fs::read(&python).unwrap();
        let dirty = "def selected(value):\n    return value + 1\n";
        let repeat_sidecar = workspace.join("semctx.db-wal");
        for (path, changed) in [(&python, dirty.as_bytes()), (&repeat_sidecar, &[][..])] {
            let (rewritten, prior_generation) = rebuild_current_record(&anchor, &before).unwrap();
            let rewritten_bytes = fs::read(&database).unwrap();
            let result = crate::verify_clean::replace_current_python_index_verification(
                &anchor,
                &before,
                &rewritten["freshnessSeal"],
                &prior_generation,
                || fs::write(path, changed),
            );
            assert!(result.is_err());
            assert_eq!(fs::read(path).unwrap(), changed);
            assert_eq!(fs::read(&baseline).unwrap(), prior);
            assert_eq!(fs::read(&database).unwrap(), rewritten_bytes);
            fs::write(&python, &original).unwrap();
            if repeat_sidecar.exists() {
                fs::remove_file(&repeat_sidecar).unwrap();
            }
            fs::write(&database, &indexed).unwrap();
        }
        let late = "def selected(value):\n    return value + 2\n";
        fs::write(&python, dirty).unwrap();
        #[cfg(feature = "native-only")]
        {
            let dirty_before =
                semctx_verification_state_native::capture_dirty_git_observation(anchor.root_path())
                    .unwrap();
            let index_path = root.join(".git").join("index");
            let index_before = fs::read(&index_path).unwrap();
            let sidecar = workspace.join("semctx.db-wal");
            let (rewritten, generation) = rebuild_current_record(&anchor, &dirty_before).unwrap();
            let rewritten_bytes = fs::read(&database).unwrap();
            assert_ne!(rewritten_bytes, indexed);
            let final_path = workspace.join("verification-state.json");
            let altered = std::str::from_utf8(&prior)
                .unwrap()
                .replace("\"verdict\": \"PASS\"", "\"verdict\": \"WARN\"");
            assert_ne!(altered.as_bytes(), prior);
            fs::write(&final_path, altered.as_bytes()).unwrap();
            let error = crate::verify_clean::replace_current_python_index_verification(
                &anchor,
                &dirty_before,
                &rewritten["freshnessSeal"],
                &generation,
                || panic!("a lost v3 comparison must stop before locking"),
            )
            .err()
            .expect("changed transition must refuse");
            assert!(
                error
                    .to_string()
                    .contains("prior verification baseline changed"),
                "{error}"
            );
            assert_eq!(fs::read(&final_path).unwrap(), altered.as_bytes());
            assert_eq!(fs::read(&database).unwrap(), rewritten_bytes);
            fs::write(&final_path, &prior).unwrap();

            for (path, changed, expected) in [
                (
                    &python,
                    late.as_bytes(),
                    "Git changed during Python transition",
                ),
                (&sidecar, &[][..], "ActiveSidecars"),
            ] {
                let error = crate::verify_clean::replace_current_python_index_verification(
                    &anchor,
                    &dirty_before,
                    &rewritten["freshnessSeal"],
                    &generation,
                    || {
                        assert_eq!(fs::read_dir(&workspace)?.count(), 4);
                        assert!(fs::write(&final_path, altered.as_bytes()).is_err());
                        fs::write(path, changed)
                    },
                )
                .err()
                .expect("changed transition must refuse");
                assert!(error.to_string().contains(expected), "{error}");
                assert_eq!(fs::read(path).unwrap(), changed);
                assert_eq!(fs::read(&index_path).unwrap(), index_before);
                assert_eq!(fs::read(&final_path).unwrap(), prior);
                assert_eq!(fs::read(&database).unwrap(), rewritten_bytes);
                fs::write(&python, dirty).unwrap();
                if sidecar.exists() {
                    fs::remove_file(&sidecar).unwrap();
                }
                assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
            }
            fs::write(&database, &indexed).unwrap();
        }
        let version = crate::index_read::tool_version().unwrap();
        let sidecar = workspace.join("semctx.db-wal");
        for source in [StalePythonSource::Unstaged, StalePythonSource::Staged] {
            if source == StalePythonSource::Staged {
                git(&["add", "--", "fixture.py"]);
            }
            assert_eq!(
                verify_stale_clean_preimage(root, &version, source)
                    .unwrap()
                    .report["verdict"],
                "BLOCK"
            );
            let index = root.join(".git/index");
            let index_before = fs::read(&index).unwrap();

            let error =
                verify_stale_clean_preimage_before_final_check(root, &version, source, || {
                    fs::write(&python, late)
                })
                .err()
                .expect("late edit must refuse stale verification");
            let diagnostic = match source {
                StalePythonSource::Unstaged => "patch changed",
                StalePythonSource::Staged => "expected a complete observation",
            };
            assert!(error.to_string().contains(diagnostic), "{error}");
            assert_eq!(fs::read_to_string(&python).unwrap(), late);
            assert_eq!(fs::read(&index).unwrap(), index_before);
            fs::write(&python, dirty).unwrap();

            let error =
                verify_stale_clean_preimage_before_final_check(root, &version, source, || {
                    fs::write(&sidecar, [])
                })
                .err()
                .expect("late SQLite sidecar must refuse stale verification");
            assert!(
                error
                    .to_string()
                    .contains("final Python index is unavailable"),
                "{error}"
            );
            assert!(fs::read(&sidecar).unwrap().is_empty());
            fs::remove_file(&sidecar).unwrap();
            assert_eq!(fs::read(&index).unwrap(), index_before);
            assert_eq!(fs::read_to_string(&python).unwrap(), dirty);
            assert_eq!(fs::read(&baseline).unwrap(), prior);
            assert_eq!(fs::read(&database).unwrap(), indexed);
        }
    }

    #[test]
    fn concurrent_pristine_database_is_preserved_and_staging_is_removed() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join(".semctx");
        fs::create_dir(&workspace).unwrap();
        let db_path = workspace.join("semctx.db");
        let anchor = FirstIndexWorkspace::from_root(directory.path()).unwrap();
        let candidate: IndexSnapshot = serde_json::from_value(json!({
            "graph": {"nodes": [], "edges": []}, "claims": [], "evidence": [],
            "metadata": {"sentinel": "candidate"}
        }))
        .unwrap();
        let mut incumbent = Vec::new();
        let result = anchor.publish_first_if(&candidate, |staging| {
            #[cfg(unix)]
            assert!(staging.join("semctx.db").is_file());
            #[cfg(windows)]
            assert!(staging.is_file());
            incumbent = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        initialize_pristine_index(&db_path).unwrap();
                        fs::read(&db_path).unwrap()
                    })
                    .join()
                    .unwrap()
            });
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&db_path).unwrap(), incumbent);
        assert_eq!(fs::read_dir(workspace).unwrap().count(), 1);
    }
    #[cfg(unix)]
    #[test]
    fn ancestor_replacement_leaves_incumbent_and_foreign_staging_intact() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("root");
        let retired = directory.path().join("retired");
        let outside = directory.path().join("outside");
        fs::create_dir_all(root.join(".semctx")).unwrap();
        fs::create_dir_all(outside.join(".semctx")).unwrap();
        let anchor = FirstIndexWorkspace::from_root(&root).unwrap();
        let outside_index = outside.join(".semctx/semctx.db");
        initialize_pristine_index(&outside_index).unwrap();
        let incumbent = fs::read(&outside_index).unwrap();
        let candidate: IndexSnapshot = serde_json::from_value(json!({
            "graph": {"nodes": [], "edges": []}, "claims": [], "evidence": [],
            "metadata": {"sentinel": "candidate"}
        }))
        .unwrap();
        let mut foreign_stage = None;
        let result = anchor.publish_first_if(&candidate, |staging| {
            assert!(staging.join("semctx.db").is_file());
            let sibling = outside.join(".semctx").join(staging.file_name().unwrap());
            fs::create_dir(&sibling).unwrap();
            fs::write(sibling.join("semctx.db"), b"foreign temporary file").unwrap();
            foreign_stage = Some(sibling);
            fs::rename(&root, &retired).unwrap();
            std::os::unix::fs::symlink(&outside, &root).unwrap();
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&outside_index).unwrap(), incumbent);
        assert_eq!(
            fs::read(foreign_stage.unwrap().join("semctx.db")).unwrap(),
            b"foreign temporary file"
        );
        assert_eq!(fs::read_dir(retired.join(".semctx")).unwrap().count(), 0);
    }
}
