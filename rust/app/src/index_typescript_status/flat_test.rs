use std::path::Path;

use semctx_index_publication::EmptySemanticRead;
use semctx_index_write::FirstIndexWorkspace;
use semctx_legacy_ts_observe::observation::ProvedFlatWorkspace;
use semctx_sql_index::PreparedIndex;
#[cfg(target_os = "macos")]
use semctx_verification_state_native::replace_baseline_if;
use semctx_verification_state_native::{PriorBaseline, capture_baseline, verification_state_bytes};
use serde_json::{Value, json};

use super::{
    DiskCapture, Failure, canonical_recorded_time, clean_git, expect, status_report, tool_version,
    verification_time,
};
use crate::index_typescript_first::exact_v8::{RecordedFlatDatabase, prove_flat_test_observation};

#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
pub(crate) enum FlatVerification {
    Read,
    Renew,
}

#[cfg(target_os = "macos")]
#[derive(Debug)]
pub(crate) struct FlatBaselineReplacement(std::io::Error);

#[cfg(target_os = "macos")]
impl std::fmt::Display for FlatBaselineReplacement {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

#[cfg(target_os = "macos")]
impl std::error::Error for FlatBaselineReplacement {}

pub(super) fn assess(
    root: &Path,
) -> Result<(Value, DiskCapture, semctx_verify_diff::LegacyVerification), Failure> {
    assess_read_with_hook(root, || Ok(()))
}

fn assess_read_with_hook(
    root: &Path,
    after_readback: impl FnOnce() -> std::io::Result<()>,
) -> Result<(Value, DiskCapture, semctx_verify_diff::LegacyVerification), Failure> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    with_authenticated(&anchor, |checkpoint, status, disk, verification| {
        checkpoint.require_current(after_readback)?;
        Ok((status, disk, verification))
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn verify<T>(
    root: &Path,
    operation: FlatVerification,
    prepare_output: impl FnOnce(&semctx_verify_diff::LegacyVerification) -> Result<T, Failure>,
) -> Result<T, Failure> {
    assess_with_readback_hook(
        root,
        operation,
        |_, _, verification| prepare_output(&verification),
        || Ok(()),
    )
}

#[cfg(target_os = "macos")]
fn assess_with_readback_hook<T>(
    root: &Path,
    operation: FlatVerification,
    prepare_output: impl FnOnce(
        Value,
        DiskCapture,
        semctx_verify_diff::LegacyVerification,
    ) -> Result<T, Failure>,
    after_readback: impl FnOnce() -> std::io::Result<()>,
) -> Result<T, Failure> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    with_authenticated(&anchor, |checkpoint, status, disk, verification| {
        let output = prepare_output(status, disk, verification)?;
        match operation {
            FlatVerification::Read => checkpoint.require_current(after_readback)?,
            FlatVerification::Renew => {
                let mut input = checkpoint.recording.clone();
                input["recordedAt"] = json!(verification_time()?);
                replace_baseline_if(
                    checkpoint.anchor.root_path(),
                    &checkpoint.baseline,
                    &input.to_string(),
                    || {
                        checkpoint
                            .require_current(after_readback)
                            .map_err(|error| std::io::Error::other(error.to_string()))
                    },
                )
                .map_err(FlatBaselineReplacement)?;
            }
        }
        Ok(output)
    })
}

#[cfg(all(
    target_os = "macos",
    feature = "typescript-v8-darwin-flat-test-repeat-preview"
))]
mod repeat;
#[cfg(all(
    target_os = "macos",
    feature = "typescript-v8-darwin-flat-test-repeat-preview"
))]
pub(crate) use repeat::record;

struct AuthenticatedCheckpoint<'a> {
    anchor: &'a FirstIndexWorkspace,
    semantic: EmptySemanticRead,
    baseline: PriorBaseline,
    database: RecordedFlatDatabase,
    git: (Value, Vec<u8>, Vec<u8>),
    retained: ProvedFlatWorkspace,
    prepared: PreparedIndex,
    #[cfg(target_os = "macos")]
    recording: Value,
}

impl AuthenticatedCheckpoint<'_> {
    fn require_current(
        &self,
        after_readback: impl FnOnce() -> std::io::Result<()>,
    ) -> Result<(), Failure> {
        let root = self.anchor.root_path();
        expect(
            clean_git(root)? == self.git,
            "TypeScript Git coordinates changed before report",
        )?;
        self.retained.revalidate_local()?;
        self.database
            .require_generation(self.anchor, &self.prepared)?;
        after_readback()?;
        self.retained.revalidate_local()?;
        self.baseline.revalidate(root)?;
        expect(
            self.semantic
                .still_matches_at(self.anchor.current_workspace()?),
            "TypeScript semantic inputs changed after index readback",
        )?;
        self.database.require_current(self.anchor)?;
        self.baseline.revalidate(root)?;
        Ok(())
    }
}

fn with_authenticated<T>(
    anchor: &FirstIndexWorkspace,
    operation: impl FnOnce(
        AuthenticatedCheckpoint<'_>,
        Value,
        DiskCapture,
        semctx_verify_diff::LegacyVerification,
    ) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let semantic = EmptySemanticRead::observe_at(anchor.current_workspace()?)
        .map_err(|error| format!("{error:?}"))?;
    let root = anchor.root_path();
    let baseline = capture_baseline(root)?;
    let database = RecordedFlatDatabase::open(anchor)?;
    let at = database.indexed_at(anchor)?;
    let prior: Value = serde_json::from_slice(baseline.bytes())?;
    let prior_time = prior["recordedAt"]
        .as_str()
        .ok_or("missing TypeScript verification timestamp")?;
    expect(
        canonical_recorded_time(&at)
            && canonical_recorded_time(prior_time)
            && at <= verification_time()?,
        "invalid TypeScript checkpoint or verification timestamp",
    )?;
    let before = clean_git(root)?;
    let head = before.0["headCommit"]
        .as_str()
        .ok_or("missing TypeScript HEAD")?;
    #[cfg(target_os = "macos")]
    let retained = prove_flat_test_observation(root, &at, None)?;
    #[cfg(target_os = "linux")]
    let retained = prove_flat_test_observation(root, &at)?;
    expect(
        retained.head() == head,
        "retained TypeScript checkout differs",
    )?;
    let prepared = crate::index_typescript_first::prepare(
        root,
        retained.observation(),
        &at,
        &tool_version().ok_or("missing TypeScript tool version")?,
        head,
        &before.1,
        &before.2,
    )?;
    let rows = database.require_generation(anchor, &prepared)?;
    let verification = semctx_verify_diff::compute_legacy_diff(&[], &rows, retained.config(), &[])?;
    let recording = json!({
        "before":before.0,"after":before.0,"analyzedSourceHash":before.0["analyzedSourceHash"],
        "verdict":verification.report["verdict"],"recordedAt":prior_time,
    });
    expect(
        verification.report["verdict"] == "PASS"
            && verification_state_bytes(&recording.to_string())? == baseline.bytes(),
        "the independently reconstructed TypeScript evidence differs",
    )?;
    let status = status_report(prepared.seal.clone())?;
    expect(
        status["verdict"] == "FRESH",
        "expected a fresh recorded TypeScript generation",
    )?;
    let field = |key| -> Result<Value, Failure> {
        Ok(serde_json::from_str(
            prepared
                .metadata
                .get(key)
                .ok_or("missing prepared TypeScript metadata")?,
        )?)
    };
    let disk = DiskCapture {
        rows,
        plane: field("plane_a_index_snapshot_v1")?,
        control: field("control_index_snapshot_v1")?,
        references: field("plane_a_unresolved_reference_index_v1")?,
        hunks: field("control_observed_hunks_v1")?,
        schema: prepared.seal["storeSchemaVersion"]
            .as_u64()
            .ok_or("missing store schema")?,
        graph_hash: prepared.seal["repositoryGraphHash"]
            .as_str()
            .ok_or("missing graph hash")?
            .to_owned(),
        root_adr: false,
        migration_path: None,
    };
    operation(
        AuthenticatedCheckpoint {
            anchor,
            semantic,
            baseline,
            database,
            git: before,
            retained,
            prepared,
            #[cfg(target_os = "macos")]
            recording,
        },
        status,
        disk,
        verification,
    )
}

#[test]
#[ignore = "requires a pinned flat TypeScript package and recorded fixture"]
fn actual_flat_read_refuses_semantic_input_created_after_db_readback() {
    struct CreatedWorking(std::path::PathBuf);
    impl Drop for CreatedWorking {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0.join("active-change.sem"));
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    let root = std::path::PathBuf::from(std::env::var_os("SEMCTX_READ_PROOF_ROOT").unwrap());
    let workspace = root.join(".semctx");
    let working = workspace.join("working");
    assert!(!working.exists());
    let before = ["config.json", "semctx.db", "verification-state.json"]
        .map(|name| std::fs::read(workspace.join(name)).unwrap());
    let mut created = None;
    let result = assess_read_with_hook(&root, || {
        std::fs::create_dir(&working)?;
        created = Some(CreatedWorking(working.clone()));
        std::fs::write(
            working.join("active-change.sem"),
            "change change.fixture\n  statement: Local observation\n",
        )
    });
    let Err(error) = result else {
        panic!("late semantic change produced a report")
    };
    assert!(
        created.is_some(),
        "did not reach the late readback hook: {error}"
    );
    assert_eq!(
        error.to_string(),
        "TypeScript semantic inputs changed after index readback"
    );
    assert_eq!(
        before,
        ["config.json", "semctx.db", "verification-state.json"]
            .map(|name| std::fs::read(workspace.join(name)).unwrap())
    );
    assert_eq!(
        std::fs::read(working.join("active-change.sem")).unwrap(),
        b"change change.fixture\n  statement: Local observation\n"
    );
    drop(created);
    assert!(!working.exists());
}
