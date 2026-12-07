use crate::index_record::{Outcome, index_payload};
use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot};
use serde_json::json;

use super::{
    AuthenticatedCheckpoint, Failure, RecordedFlatDatabase, clean_git, expect,
    prove_flat_test_observation, replace_baseline_if, tool_version, verification_state_bytes,
    verification_time, with_authenticated,
};

pub(crate) fn record(anchor: &FirstIndexWorkspace) -> Result<Outcome, Failure> {
    with_authenticated(anchor, |prior, _, _, verification| {
        repeat(prior, verification.report)
    })
}

fn repeat(
    prior: AuthenticatedCheckpoint<'_>,
    report: serde_json::Value,
) -> Result<Outcome, Failure> {
    let anchor = prior.anchor;
    let root = anchor.root_path();
    let at = verification_time()?;
    let indexed_at = prior.prepared.seal["indexedAt"]
        .as_str()
        .ok_or("missing prior index timestamp")?;
    let recorded_at = prior.recording["recordedAt"]
        .as_str()
        .ok_or("missing prior verification timestamp")?;
    expect(
        at.as_str() > indexed_at && at.as_str() > recorded_at,
        "TypeScript repeat requires an advancing clock",
    )?;
    let observed = prove_flat_test_observation(root, &at, None)?;
    let head = prior.git.0["headCommit"]
        .as_str()
        .ok_or("missing retained TypeScript HEAD")?;
    expect(
        observed.head() == head && observed.config() == prior.retained.config(),
        "the TypeScript repeat configuration or HEAD changed",
    )?;
    let rebuilt = crate::index_typescript_first::prepare(
        root,
        observed.observation(),
        &at,
        &tool_version().ok_or("missing TypeScript tool version")?,
        head,
        &prior.git.1,
        &prior.git.2,
    )?;
    let stable = [
        "repositoryGraphHash",
        "semanticModelHash",
        "analysisInputHash",
        "workingDiffHash",
        "toolVersion",
    ];
    expect(
        stable
            .iter()
            .all(|key| rebuilt.seal[*key] == prior.prepared.seal[*key]),
        "rebuilt TypeScript facts differ from the authenticated checkpoint",
    )?;
    let mut payload = index_payload(&rebuilt, json!(1))?;
    payload["verification"] = json!({"recorded":true, "report":report});
    let mut rows = rebuilt.rows.clone();
    rows["metadata"] = serde_json::to_value(&rebuilt.metadata)?;
    let snapshot: IndexSnapshot = serde_json::from_value(rows)?;
    let mut recording = prior.recording.clone();
    recording["recordedAt"] = json!(at);
    let recording = recording.to_string();
    verification_state_bytes(&recording)?;
    let destination = root.join(".semctx/verification-state.json");

    prior.require_current(|| Ok(()))?;
    let incumbent = prior.database.capture_for_replace(anchor)?;
    let require_source = || -> Result<(), Failure> {
        prior.retained.revalidate_local()?;
        observed.revalidate_local()?;
        expect(
            prior.semantic.still_matches_at(anchor.current_workspace()?),
            "TypeScript semantic inputs changed during repeat",
        )?;
        prior.baseline.revalidate(root)?;
        prior.database.require_same_named_inode(anchor)
    };
    let require_inputs = || -> Result<(), Failure> {
        expect(
            clean_git(root)? == prior.git,
            "TypeScript Git coordinates changed during repeat",
        )?;
        require_source()
    };
    anchor.replace_existing_if(&incumbent, &snapshot, require_inputs)?;

    let publish_proof = || -> Result<(), Failure> {
        prior.database.require_same_named_inode(anchor)?;
        let database = RecordedFlatDatabase::open(anchor)?;
        let rows = database.require_generation(anchor, &rebuilt)?;
        let verification =
            semctx_verify_diff::compute_legacy_diff(&[], &rows, observed.config(), &[])?.report;
        expect(
            verification == payload["verification"]["report"] && verification["verdict"] == "PASS",
            "rebuilt TypeScript verification differs from the prepared report",
        )?;
        replace_baseline_if(root, &prior.baseline, &recording, || {
            (|| -> Result<(), Failure> {
                require_inputs()?;
                database.require_generation(anchor, &rebuilt)?;
                require_source()?;
                database.require_current(anchor)
            })()
            .map_err(|error| std::io::Error::other(error.to_string()))
        })?;
        Ok(())
    };
    Ok(match publish_proof() {
        Ok(()) => Outcome::Recorded {
            payload,
            destination,
            json: true,
        },
        Err(error) => Outcome::Rebuilt(error.to_string()),
    })
}
