#[cfg(feature = "typescript-v8-linux-arm64-flat-test-ordinary-record-preview")]
use super::refuse;
use super::{
    Error, FirstIndexWorkspace, Outcome, TIMESTAMP, capture_clean_git, finish_flat_record,
    installed_paths, installed_worker_pins, layout, observe_clean_status,
    open_nofollow_directory_chain, validate_flat_test_documents,
};
use semctx_legacy_ts_observe::observation::{FlatLinuxArm64TestCandidate, ProvedFlatWorkspace};
use serde_json::Value;

pub(super) fn first_record(anchor: &FirstIndexWorkspace) -> Result<Outcome, Box<dyn Error>> {
    let root = anchor.root_path();
    layout(root, None, false, false)?;
    let before = capture_clean_git(root)?;
    let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
    finish(anchor, &before, head, &at, || {
        FlatLinuxArm64TestCandidate::capture(root, &at)
    })
}

#[cfg(feature = "typescript-v8-linux-arm64-flat-test-ordinary-record-preview")]
pub(super) fn run_ordinary(anchor: &FirstIndexWorkspace, json_output: bool) -> Option<i32> {
    if let Err(error) = anchor.current_workspace() {
        return Some(refuse(&error.to_string()));
    }
    let root = anchor.root_path();
    layout(root, None, false, false).ok()?;
    let before = capture_clean_git(root).ok()?;
    let head = observe_clean_status(&before.1).ok()?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP).ok()?;
    let candidate = FlatLinuxArm64TestCandidate::capture(root, &at);
    if let Err(error) = anchor.current_workspace() {
        return Some(refuse(&error.to_string()));
    }
    let candidate = candidate.ok()?;
    if !candidate.has_paired_test_project() {
        return None;
    }
    Some(match finish(anchor, &before, head, &at, || Ok(candidate)) {
        Ok(mut outcome) => {
            if let Outcome::Recorded { json, .. } = &mut outcome {
                *json = json_output;
            }
            outcome.write()
        }
        Err(error) => refuse(&error.to_string()),
    })
}

fn finish(
    anchor: &FirstIndexWorkspace,
    before: &(Value, Vec<u8>),
    head: &str,
    at: &str,
    capture: impl FnOnce() -> Result<FlatLinuxArm64TestCandidate, Box<dyn Error>>,
) -> Result<Outcome, Box<dyn Error>> {
    let retained = prove_candidate(anchor.root_path(), at, capture)?;
    finish_flat_record(anchor, before, head, at, retained, None, || Ok(()))
}

#[cfg(feature = "typescript-v8-linux-arm64-flat-test-read-preview")]
pub(crate) fn prove_flat_test_observation(
    root: &std::path::Path,
    at: &str,
) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
    prove_candidate(root, at, || FlatLinuxArm64TestCandidate::capture(root, at))
}

fn prove_candidate(
    root: &std::path::Path,
    at: &str,
    capture: impl FnOnce() -> Result<FlatLinuxArm64TestCandidate, Box<dyn Error>>,
) -> Result<ProvedFlatWorkspace, Box<dyn Error>> {
    let proof_pin = include_str!(
        "../../../../legacy-typescript-preview/tests/native-v8-musl-arm64/driver/flat-test-coverage.sha256"
    ).trim();
    if option_env!("SEMCTX_PRIVATE_V8_FLAT_TEST_PROOF_SHA256") != Some(proof_pin) {
        return Err("missing or mismatched package V8 flat test proof pin".into());
    }
    let (worker, frozen) = installed_paths()?;
    let _package_directories = open_nofollow_directory_chain(&frozen)?;
    let (length, pin) = installed_worker_pins()?;
    let retained = capture()?.prove(at, &worker, length, pin, &frozen)?;
    validate_flat_test_documents(retained.observation(), root)?;
    Ok(retained)
}
