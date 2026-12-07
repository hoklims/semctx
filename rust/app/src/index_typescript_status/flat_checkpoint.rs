use std::collections::BTreeMap;

use semctx_index_write::{IndexRows, IndexSnapshot};
use semctx_sql_index::PreparedIndex;
use semctx_verification_state_native::verification_state_bytes;
use serde_json::{Value, json};

use super::{DiskCapture, Failure, expect, status_report};
use crate::index_typescript_first::{decode_record_rows, record_metadata};

pub(crate) fn require_generation(
    prepared: &PreparedIndex,
    metadata: BTreeMap<String, String>,
    raw: IndexRows,
) -> Result<Value, Failure> {
    let mut rows = prepared.rows.clone();
    rows["metadata"] = serde_json::to_value(&prepared.metadata)?;
    let snapshot: IndexSnapshot = serde_json::from_value(rows)?;
    if metadata != record_metadata(&snapshot) {
        return Err(
            "retained TypeScript SQLite metadata differs from the analyzed generation".into(),
        );
    }
    decode_record_rows(
        raw,
        prepared.seal["repositoryGraphHash"]
            .as_str()
            .ok_or("missing TypeScript graph hash")?,
    )
}

pub(super) struct Report {
    pub(super) status: Value,
    pub(super) disk: DiskCapture,
    #[cfg(unix)]
    pub(super) verification: semctx_verify_diff::LegacyVerification,
    #[cfg(target_os = "macos")]
    pub(super) recording: Value,
}

pub(super) fn authenticate(
    prepared: &PreparedIndex,
    rows: Value,
    config: &Value,
    state: &Value,
    prior_time: &str,
    baseline: &[u8],
) -> Result<Report, Failure> {
    let verification = semctx_verify_diff::compute_legacy_diff(&[], &rows, config, &[])?;
    let recording = json!({
        "before":state,"after":state,"analyzedSourceHash":state["analyzedSourceHash"],
        "verdict":verification.report["verdict"],"recordedAt":prior_time,
    });
    expect(
        verification.report["verdict"] == "PASS"
            && verification_state_bytes(&recording.to_string())? == baseline,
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
    Ok(Report {
        status,
        disk,
        #[cfg(unix)]
        verification,
        #[cfg(target_os = "macos")]
        recording,
    })
}
