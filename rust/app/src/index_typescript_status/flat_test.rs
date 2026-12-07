use std::path::Path;

use semctx_index_publication::EmptySemanticRead;
use semctx_index_write::FirstIndexWorkspace;
use semctx_verification_state_native::{capture_baseline, verification_state_bytes};
use serde_json::{Value, json};

use super::{
    DiskCapture, Failure, canonical_recorded_time, clean_git, expect, status_report, tool_version,
    verification_time,
};
use crate::index_typescript_first::exact_v8::{RecordedFlatDatabase, prove_flat_test_observation};

pub(super) fn assess(
    root: &Path,
) -> Result<(Value, DiskCapture, semctx_verify_diff::LegacyVerification), Failure> {
    assess_with_readback_hook(root, || Ok(()))
}

fn assess_with_readback_hook(
    root: &Path,
    after_readback: impl FnOnce() -> std::io::Result<()>,
) -> Result<(Value, DiskCapture, semctx_verify_diff::LegacyVerification), Failure> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let semantic = EmptySemanticRead::observe_at(anchor.current_workspace()?)
        .map_err(|error| format!("{error:?}"))?;
    let root = anchor.root_path();
    let baseline = capture_baseline(root)?;
    let database = RecordedFlatDatabase::open(&anchor)?;
    let at = database.indexed_at(&anchor)?;
    expect(
        canonical_recorded_time(&at) && at <= verification_time()?,
        "invalid TypeScript checkpoint timestamp",
    )?;
    let before = clean_git(root)?;
    let head = before.0["headCommit"]
        .as_str()
        .ok_or("missing TypeScript HEAD")?;
    let retained = prove_flat_test_observation(root, &at, None)?;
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
    let rows = database.require_generation(&anchor, &prepared)?;
    let verification = semctx_verify_diff::compute_legacy_diff(&[], &rows, retained.config(), &[])?;
    let input = json!({
        "before":before.0,"after":before.0,"analyzedSourceHash":before.0["analyzedSourceHash"],
        "verdict":verification.report["verdict"],"recordedAt":at,
    });
    expect(
        verification.report["verdict"] == "PASS"
            && verification_state_bytes(&input.to_string())? == baseline.bytes(),
        "the independently reconstructed TypeScript evidence differs",
    )?;
    let status = status_report(prepared.seal.clone())?;
    expect(
        status["verdict"] == "FRESH",
        "expected a fresh recorded TypeScript generation",
    )?;
    expect(
        clean_git(root)? == before,
        "TypeScript Git coordinates changed before report",
    )?;
    retained.revalidate_local()?;
    database.require_generation(&anchor, &prepared)?;
    after_readback()?;
    retained.revalidate_local()?;
    baseline.revalidate(root)?;
    expect(
        semantic.still_matches_at(anchor.current_workspace()?),
        "TypeScript semantic inputs changed after index readback",
    )?;
    database.require_current(&anchor)?;
    baseline.revalidate(root)?;
    let field = |key| -> Result<Value, Failure> {
        Ok(serde_json::from_str(
            prepared
                .metadata
                .get(key)
                .ok_or("missing prepared TypeScript metadata")?,
        )?)
    };
    Ok((
        status,
        DiskCapture {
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
        },
        verification,
    ))
}

#[test]
#[ignore = "requires a signed Darwin flat TypeScript package and recorded fixture"]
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
    let result = assess_with_readback_hook(&root, || {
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
