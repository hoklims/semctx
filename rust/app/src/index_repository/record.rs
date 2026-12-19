use super::{CodedFailure, Failure, ISO_MILLISECONDS, coded, load_config};
use crate::index_record::{Baseline, Outcome};
use crate::semantic_slice::indexing::IndexingSemantics;
use semctx_canonical::digest_canonical;
use semctx_index_publication::{canonical_repository_path, repository_facts_hash};
use semctx_index_snapshot::{decode_repository_facts, read_checkpointed_index_health_snapshot};
use semctx_verification_state_native::{
    capture_recordable_verification_git_state, check_recordable_git_inputs,
    fingerprint_verification_source, is_recordable_git_refusal, publish_first, replace_baseline_if,
};
use serde_json::{Value, json};
use std::path::Path;

struct RecoveryContext {
    root: std::path::PathBuf,
    baseline: Baseline,
    before_git: Value,
}

#[derive(PartialEq, Eq)]
struct RecoveryFingerprint {
    snapshot_hash: String,
    facts_hash: String,
    config_hash: String,
    semantic_hash: String,
}

pub(super) fn recover(root_arg: &Path, workers: Value, json_flag: bool) -> i32 {
    let context = match prepare_before(root_arg) {
        Ok(context) => context,
        Err(error) => return emit_pre_rebuild_error(&error),
    };
    let (index_payload, _, _, _) =
        match super::build_index(&context.root, workers, super::IndexMode::Record) {
            Ok(indexed) => indexed,
            Err(error) => return emit_pre_rebuild_error(&error),
        };
    match finish_recovery(&context, index_payload) {
        Ok((payload, destination)) => Outcome::Recorded {
            payload,
            destination,
            json: json_flag,
        }
        .write(),
        Err(error) => {
            let code = error
                .downcast_ref::<CodedFailure>()
                .map_or("STORE_ERROR", |coded_err| coded_err.code);
            eprintln!("ERROR [{code}] index rebuilt but evidence was not recorded: {error}");
            println!(
                "{:#}",
                json!({
                    "indexRebuilt": true,
                    "evidenceRecorded": false,
                    "cause": error.to_string(),
                })
            );
            1
        }
    }
}

fn emit_pre_rebuild_error(error: &Failure) -> i32 {
    let code = error
        .downcast_ref::<CodedFailure>()
        .map_or("STORE_ERROR", |coded_err| coded_err.code);
    super::failure(code, &error.to_string())
}

fn prepare_before(root_arg: &Path) -> Result<RecoveryContext, Failure> {
    let root = canonical_repository_path(root_arg).map_err(|error| {
        if !root_arg.exists() {
            coded("CONFIG_NOT_FOUND", error)
        } else {
            coded("GIT_ERROR", error)
        }
    })?;
    let _config = load_config(&root)?;
    let baseline = Baseline::capture_replaceable(&root).ok_or_else(|| {
        coded(
            "INVALID_TASK_INPUT",
            "existing verification baseline cannot be captured for replacement",
        )
    })?;
    // Fail fast before semantic lifecycle validation can hash the repository
    // against an existing v3 baseline.
    check_recordable_git_inputs(&root).map_err(map_recordable_git_error)?;
    let _semantics =
        IndexingSemantics::read(&root).map_err(|error| coded("CONFIG_INVALID", error))?;
    let before_git =
        capture_recordable_verification_git_state(&root).map_err(map_recordable_git_error)?;
    Ok(RecoveryContext {
        root,
        baseline,
        before_git,
    })
}

fn finish_recovery(
    context: &RecoveryContext,
    index_payload: Value,
) -> Result<(Value, std::path::PathBuf), Failure> {
    finish_recovery_with_hooks(context, index_payload, || Ok(()), || Ok(()))
}

fn finish_recovery_with_hooks(
    context: &RecoveryContext,
    index_payload: Value,
    before_verify: impl FnOnce() -> Result<(), Failure>,
    after_verify: impl FnOnce() -> Result<(), Failure>,
) -> Result<(Value, std::path::PathBuf), Failure> {
    let seal = &index_payload["freshnessSeal"];
    let after_rebuild = capture_recovery_index(&context.root, seal)?;
    before_verify()?;
    let verified = super::verify::verify_for_recovery(&context.root)?;
    after_verify()?;
    let before_record = capture_recovery_index(&context.root, seal)?;

    validate_recovery_stability(&after_rebuild, &verified, &before_record, seal)?;

    let after_git = capture_recordable_verification_git_state(&context.root)
        .map_err(map_recordable_git_error)?;
    let analyzed_source_hash =
        fingerprint_verification_source(&verified.head_sha, &verified.diff_bytes);
    if after_git != context.before_git
        || after_git["analyzedSourceHash"].as_str() != Some(analyzed_source_hash.as_str())
    {
        return Err(coded(
            "GIT_ERROR",
            "repository state changed while verification was running",
        ));
    }

    let snapshot_before_write = read_checkpointed_index_health_snapshot(&context.root)
        .map_err(|error| coded("STORE_ERROR", format!("{error:?}")))?;
    let verdict = verified.report["verdict"].as_str().unwrap_or("BLOCK");
    let recorded_at = seal["indexedAt"]
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            time::OffsetDateTime::now_utc()
                .format(ISO_MILLISECONDS)
                .unwrap_or_default()
        });
    let state_payload = json!({
        "before": context.before_git,
        "after": after_git,
        "analyzedSourceHash": analyzed_source_hash,
        "verdict": verdict,
        "recordedAt": recorded_at,
    })
    .to_string();

    match &context.baseline {
        Baseline::Absent => {
            publish_first(&context.root, &state_payload)
                .map_err(|error| coded("IO_ERROR", error))?;
        }
        Baseline::Existing(prior) => {
            replace_baseline_if(&context.root, prior, &state_payload, || {
                let recheck_git = capture_recordable_verification_git_state(&context.root)
                    .map_err(std::io::Error::other)?;
                if recheck_git != context.before_git {
                    return Err(std::io::Error::other(
                        "working tree changed during baseline replacement",
                    ));
                }
                let recheck_snapshot = read_checkpointed_index_health_snapshot(&context.root)
                    .map_err(|error| std::io::Error::other(format!("{error:?}")))?;
                if recheck_snapshot != snapshot_before_write {
                    return Err(std::io::Error::other(
                        "index changed during baseline replacement",
                    ));
                }
                Ok(())
            })
            .map_err(|error| coded("IO_ERROR", error))?;
        }
    }

    let mut payload = index_payload;
    payload["verification"] = json!({
        "recorded": true,
        "report": verified.report,
    });
    let destination = context
        .root
        .join(Path::new(".semctx").join("verification-state.json"));
    Ok((payload, destination))
}

fn capture_recovery_index(root: &Path, seal: &Value) -> Result<RecoveryFingerprint, Failure> {
    let snapshot = read_checkpointed_index_health_snapshot(root)
        .map_err(|error| coded("STORE_ERROR", format!("{error:?}")))?;
    let Some(raw) = snapshot.control_index_snapshot.as_deref() else {
        return Err(coded(
            "GIT_ERROR",
            "the rebuilt index inputs changed during recovery",
        ));
    };
    let parsed: Value = serde_json::from_str(raw).map_err(|_| {
        coded(
            "GIT_ERROR",
            "the rebuilt index inputs changed during recovery",
        )
    })?;
    if parsed["schemaVersion"] != 2
        || parsed["capturedAt"] != seal["indexedAt"]
        || parsed["repositoryRoot"] != seal["indexedRepositoryRoot"]
        || parsed["headCommit"] != seal["indexedHeadCommit"]
        || parsed["workingDiffHash"] != seal["indexedWorkingDiffHash"]
        || parsed["repositoryGraphHash"] != seal["indexedRepositoryGraphHash"]
        || parsed["semanticModelHash"] != seal["indexedSemanticModelHash"]
        || parsed["analysisInputHash"] != seal["indexedAnalysisInputHash"]
        || parsed["toolVersion"] != seal["indexedToolVersion"]
        || parsed["storeSchemaVersion"] != seal["indexedStoreSchemaVersion"]
        || parsed["planeAIndexSnapshotHash"] != seal["indexedPlaneAIndexSnapshotHash"]
    {
        return Err(coded(
            "GIT_ERROR",
            "the rebuilt index inputs changed during recovery",
        ));
    }
    let snapshot_hash = digest_canonical(&json!(snapshot.control_index_snapshot))
        .map_err(|error| coded("INTERNAL_ERROR", error))?;
    let rows = decode_repository_facts(snapshot).map_err(|_| {
        coded(
            "GIT_ERROR",
            "the rebuilt index inputs changed during recovery",
        )
    })?;
    let facts_hash =
        repository_facts_hash(&rows).map_err(|error| coded("INTERNAL_ERROR", error))?;
    if facts_hash != seal["indexedRepositoryGraphHash"] {
        return Err(coded(
            "GIT_ERROR",
            "the rebuilt index inputs changed during recovery",
        ));
    }
    let config = load_config(root)?;
    let config_hash = digest_canonical(&config).map_err(|error| coded("INTERNAL_ERROR", error))?;
    let semantics =
        IndexingSemantics::read(root).map_err(|error| coded("CONFIG_INVALID", error))?;
    if semantics.model_hash != seal["indexedSemanticModelHash"] {
        return Err(coded(
            "GIT_ERROR",
            "the rebuilt index inputs changed during recovery",
        ));
    }
    let semantic_hash = semantics.semantic_input_hash()?;
    Ok(RecoveryFingerprint {
        snapshot_hash,
        facts_hash,
        config_hash,
        semantic_hash,
    })
}

fn validate_recovery_stability(
    after_rebuild: &RecoveryFingerprint,
    verified: &super::verify::RecoveryVerificationOutcome,
    before_record: &RecoveryFingerprint,
    seal: &Value,
) -> Result<(), Failure> {
    if after_rebuild.semantic_hash != before_record.semantic_hash
        || verified.analyzed_semantic_hash.is_empty()
        || verified.analyzed_semantic_hash != after_rebuild.semantic_hash
    {
        return Err(coded(
            "GIT_ERROR",
            "semantic or evidence inputs changed during recovery verification",
        ));
    }
    if after_rebuild.snapshot_hash != before_record.snapshot_hash
        || verified.analyzed_snapshot_hash != after_rebuild.snapshot_hash
        || after_rebuild.facts_hash != before_record.facts_hash
        || verified.analyzed_facts_hash != after_rebuild.facts_hash
        || after_rebuild.config_hash != before_record.config_hash
        || verified.analyzed_config_hash != after_rebuild.config_hash
        || &verified.seal != seal
    {
        return Err(coded(
            "GIT_ERROR",
            "the analyzed index changed while recovery verification was running",
        ));
    }
    Ok(())
}

fn map_recordable_git_error(error: std::io::Error) -> Failure {
    if is_recordable_git_refusal(&error) {
        coded("INVALID_TASK_INPUT", error)
    } else {
        coded("GIT_ERROR", error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_repository::verify::RecoveryVerificationOutcome;

    #[test]
    fn validate_recovery_stability_rejects_snapshot_facts_config_and_semantic_drift() {
        let base = RecoveryFingerprint {
            snapshot_hash: "sha256:aaa".into(),
            facts_hash: "sha256:bbb".into(),
            config_hash: "sha256:ccc".into(),
            semantic_hash: "sha256:ddd".into(),
        };
        let seal = json!({"sealHash": "sha256:seal"});
        let valid = RecoveryVerificationOutcome {
            report: json!({"verdict": "PASS"}),
            head_sha: "a".repeat(40),
            diff_bytes: Vec::new(),
            seal: seal.clone(),
            analyzed_snapshot_hash: "sha256:aaa".into(),
            analyzed_facts_hash: "sha256:bbb".into(),
            analyzed_config_hash: "sha256:ccc".into(),
            analyzed_semantic_hash: "sha256:ddd".into(),
        };
        assert!(validate_recovery_stability(&base, &valid, &base, &seal).is_ok());

        let mut semantic_aba = valid;
        semantic_aba.analyzed_semantic_hash = "sha256:other".into();
        let err = validate_recovery_stability(&base, &semantic_aba, &base, &seal)
            .unwrap_err()
            .to_string();
        assert!(err.contains("semantic or evidence inputs changed"));

        let mut facts_aba = RecoveryVerificationOutcome {
            report: json!({"verdict": "PASS"}),
            head_sha: "a".repeat(40),
            diff_bytes: Vec::new(),
            seal: seal.clone(),
            analyzed_snapshot_hash: "sha256:aaa".into(),
            analyzed_facts_hash: "sha256:tampered".into(),
            analyzed_config_hash: "sha256:ccc".into(),
            analyzed_semantic_hash: "sha256:ddd".into(),
        };
        let err = validate_recovery_stability(&base, &facts_aba, &base, &seal)
            .unwrap_err()
            .to_string();
        assert!(err.contains("analyzed index changed"));

        facts_aba.analyzed_facts_hash = "sha256:bbb".into();
        let mut drifted_config = RecoveryFingerprint {
            snapshot_hash: base.snapshot_hash.clone(),
            facts_hash: base.facts_hash.clone(),
            config_hash: "sha256:newcfg".into(),
            semantic_hash: base.semantic_hash.clone(),
        };
        assert!(validate_recovery_stability(&base, &facts_aba, &drifted_config, &seal).is_err());

        drifted_config.config_hash = base.config_hash.clone();
        drifted_config.snapshot_hash = "sha256:newsnap".into();
        assert!(validate_recovery_stability(&base, &facts_aba, &drifted_config, &seal).is_err());
    }
}
