use super::super::{Failure, ISO_MILLISECONDS, coded, status};
use crate::index_record::Baseline;
use semctx_verification_state_native::{
    capture_recordable_verification_git_state, fingerprint_verification_source,
    is_recordable_git_refusal, publish_first, replace_baseline_if,
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) struct RecordedContext {
    baseline: Baseline,
    before_git: Value,
}

pub(super) fn capture_before(root: &Path) -> Result<RecordedContext, Failure> {
    let baseline = Baseline::capture_replaceable(root).ok_or_else(|| {
        coded(
            "INVALID_TASK_INPUT",
            "existing verification baseline cannot be captured for replacement",
        )
    })?;
    let before_git =
        capture_recordable_verification_git_state(root).map_err(map_recordable_error)?;
    Ok(RecordedContext {
        baseline,
        before_git,
    })
}

pub(super) fn publish_baseline(
    root: &Path,
    context: &RecordedContext,
    resolved_head: &str,
    resolved_diff: &[u8],
    verdict: &str,
    seal_before: &Value,
) -> Result<String, Failure> {
    #[cfg(feature = "native-analysis-preview")]
    {
        let snapshot = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root)
            .map_err(|e| coded("STORE_ERROR", format!("{e:?}")))?;
        if let Some(raw) = snapshot.plane_a_index_snapshot.as_deref() {
            let plane: Value = serde_json::from_str(raw)?;
            if plane["sidecar"]["partial"] == true {
                return Err(coded(
                    "INVALID_TASK_INPUT",
                    "navigation indexes cannot record verification",
                ));
            }
            super::super::require_recordable_sources(&plane["sidecar"], &plane["workspace"])?;
        }
    }
    let analyzed_source_hash = fingerprint_verification_source(resolved_head, resolved_diff);
    let after_git =
        capture_recordable_verification_git_state(root).map_err(map_recordable_error)?;
    if after_git != context.before_git
        || after_git["analyzedSourceHash"].as_str() != Some(analyzed_source_hash.as_str())
    {
        return Err(coded(
            "GIT_ERROR",
            "working tree changed while verifying; retry semctx verify diff --record",
        ));
    }
    let observation = status::observe_detailed(root, false)?;
    #[cfg(feature = "native-analysis-preview")]
    if !matches!(
        observation.capture,
        Some(status::LiveCapture::Compiler { .. })
    ) {
        return Err(coded(
            "INVALID_TASK_INPUT",
            "native verification recording requires a current compiler capture",
        ));
    }
    let current_status = observation.report;
    if &current_status["freshnessSeal"] != seal_before {
        return Err(coded(
            "STORE_ERROR",
            "index snapshot changed while recording verification baseline",
        ));
    }
    let recorded_at = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .map_err(|error| coded("INTERNAL_ERROR", error))?;
    let payload = json!({
        "before": context.before_git,
        "after": after_git,
        "analyzedSourceHash": analyzed_source_hash,
        "verdict": verdict,
        "recordedAt": recorded_at,
    })
    .to_string();
    match &context.baseline {
        Baseline::Absent => {
            publish_first(root, &payload).map_err(|error| coded("IO_ERROR", error))?;
        }
        Baseline::Existing(prior) => {
            replace_baseline_if(root, prior, &payload, || {
                let recheck = capture_recordable_verification_git_state(root)
                    .map_err(std::io::Error::other)?;
                if recheck != context.before_git {
                    return Err(std::io::Error::other(
                        "working tree changed during baseline replacement",
                    ));
                }
                Ok(())
            })
            .map_err(|error| coded("IO_ERROR", error))?;
        }
    }
    Ok(".semctx/verification-state.json".to_owned())
}

fn map_recordable_error(error: std::io::Error) -> Failure {
    if is_recordable_git_refusal(&error) {
        coded("INVALID_TASK_INPUT", error)
    } else {
        coded("GIT_ERROR", error)
    }
}
