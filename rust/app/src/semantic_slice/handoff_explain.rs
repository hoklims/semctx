#[cfg(feature = "handoff-explain-preview")]
use std::path::Path;
#[cfg(feature = "handoff-explain-preview")]
use std::sync::OnceLock;

#[cfg(feature = "handoff-explain-preview")]
use semctx_canonical::{canonical_json, digest_canonical};
#[cfg(feature = "handoff-explain-preview")]
use serde_json::{Value, json};

pub(super) mod contract;
mod coordinates;
#[cfg(feature = "handoff-explain-preview")]
use super::verify::reconciliation::reconcile_dirty_inputs;
pub(super) mod planning_bundle;
#[cfg(feature = "handoff-explain-preview")]
mod project;
#[cfg(feature = "handoff-explain-preview")]
pub(super) mod reader;
pub(super) mod receipt;
#[cfg(feature = "handoff-explain-preview")]
use crate::mcp_dispatch::schema_shape::SchemaShape;

#[cfg(feature = "handoff-explain-preview")]
pub(crate) fn valid_arguments(arguments: &Value) -> bool {
    let request = &arguments["request"];
    arguments
        .as_object()
        .is_some_and(|fields| fields.len() == 2)
        && request.as_object().is_some_and(|fields| fields.len() == 2)
        && request["schemaVersion"].as_f64() == Some(1.0)
        && request["capsuleHash"].as_str().is_some_and(valid_hash)
}

pub(super) fn valid_hash(hash: &str) -> bool {
    hash.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

#[cfg(feature = "handoff-explain-preview")]
pub(crate) fn report(root: &Path, request: &Value) -> Option<Value> {
    static SHAPE: OnceLock<Option<SchemaShape>> = OnceLock::new();
    let schema = SHAPE
        .get_or_init(|| {
            let schema = serde_json::from_str(include_str!("handoff_explain/schema.json")).ok()?;
            SchemaShape::from_schema(schema).ok()
        })
        .as_ref()?;
    let hash = request["capsuleHash"]
        .as_str()
        .filter(|hash| valid_hash(hash))?;
    let read =
        || reader::read_stored_handoff(root, hash, |record| schema.validate(record, "").is_ok());
    let record = match read() {
        Ok(record) => record,
        Err(error) => {
            if read().err() != Some(error) {
                return None;
            }
            return Some(refusal(error.code()));
        }
    };
    #[cfg(windows)]
    let _workspace = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
    let bytes = canonical_json(&record).ok()?;
    if receipt::verify_handoff_v2_hashes(bytes.as_bytes(), hash).is_err() {
        return Some(refusal("ARTIFACT_INVALID"));
    }
    let bundle = &record["request"]["planningBundle"];
    let capsule = &record["capsule"];
    if !supported(bundle, capsule) {
        return None;
    }
    if planning_bundle::verify_persisted_planning_bindings(&record).is_err() {
        return Some(refusal("ARTIFACT_INVALID"));
    }
    if !contract::valid(&record, hash) {
        return None;
    }
    let identity = ordinary_git_identity(root)?;
    if capsule["repositoryIdentity"] != identity {
        return Some(refusal("WRONG_REPOSITORY"));
    }
    let before = semctx_verification_state_native::capture_recordable_git_observation(root).ok()?;
    let observed = clean(root).or_else(|| reconcile_dirty_inputs::reconstruct(root));
    let after = semctx_verification_state_native::capture_recordable_git_observation(root).ok()?;
    let current = if before == after {
        observed?
    } else {
        json!({
            "repositoryIdentity":identity,"headCommit":null,"workingDiffHash":null,
            "indexFreshnessVerdict":"UNSEALED","currentFreshnessSealHash":null,
        })
    };
    if read().ok().as_ref() != Some(&record) {
        return None;
    }
    let now = time::OffsetDateTime::now_utc()
        .format(time::macros::format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .ok()?;
    project::explain_clean_record(bytes.as_bytes(), hash, &current, &now)
}

#[cfg(feature = "handoff-explain-preview")]
fn supported(bundle: &Value, capsule: &Value) -> bool {
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let expectations = change_set["semanticExpectations"].as_array();
    let edits = change_set["repositoryEditExpectations"].as_array();
    envelope["profile"] == "local_patch"
        && envelope["risk"] == "R1"
        && envelope["declaredReconciliationScope"]["kind"] == "file"
        && envelope["resolvedBindings"]
            .as_array()
            .is_some_and(|items| items.len() == 1)
        && envelope.get("authoredTargetBinding").is_none()
        && envelope.get("advisoryTargetRef").is_none()
        && bundle.get("acceptedTargetBinding").is_none()
        && expectations.is_some_and(|items| items.len() == 1 && items[0]["kind"] == "goal")
        && edits.is_some_and(|items| items.len() == 1 && items[0]["kind"] == "modify")
        && capsule["progress"]["state"] == "not_started"
        && capsule["nextValidTransition"]["kind"] == "refinement_step"
        && capsule["reconciliationReasonCodes"] == json!(["MISSING_PLANNED_EDIT"])
}

#[cfg(feature = "handoff-explain-preview")]
pub(super) fn ordinary_git_identity(root: &Path) -> Option<String> {
    let git = root.join(".git");
    let metadata = git.symlink_metadata().ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }

    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || git.join("commondir").symlink_metadata().is_ok()
    {
        return None;
    }
    Some(format!("repo:{}", root.file_name()?.to_str()?))
}

#[cfg(feature = "handoff-explain-preview")]
fn clean(root: &Path) -> Option<Value> {
    let identity = ordinary_git_identity(root)?;
    let observed = super::verify::reconciliation::capture(root)?;
    if super::verify::reconciliation::capture(root).as_ref() != Some(&observed) {
        return None;
    }
    let baseline = &observed["baseline"];
    let diff = digest_canonical(&json!({
        "domain":"SEMCTX_CANDIDATE_DIFF_V1","changes":[],"observedHunkIds":[],
    }))
    .ok()?;
    Some(json!({
        "repositoryIdentity":identity,
        "headCommit":baseline["planningCommit"],"workingDiffHash":diff,
        "indexFreshnessVerdict":"FRESH","currentFreshnessSealHash":baseline["freshnessSealHash"],
    }))
}

#[cfg(feature = "handoff-explain-preview")]
fn refusal(reason: &str) -> Value {
    json!({
        "schemaVersion":1,"kind":"control_continuation_result","operation":"explain",
        "status":"REFUSED","reasonCode":reason,"report":null,
    })
}
