use super::{
    Failure, OrdinaryGeneration, ReadPurpose, canonical_json, canonical_recorded_time, clean_git,
    disk_from_generation, expect, observe_clean_status, observe_empty_model, status_report,
    tool_version, verification_time,
};
use crate::anchored_local_read::{RetainedInput, same_snapshot};
use crate::index_read::{
    color_enabled, render_health_text, render_status_text, typescript_python_index_health,
};
use crate::index_typescript_first::{prepare, record_metadata};
use rustix::fs::fstat;
use semctx_index_health_projection::project_index_health_data;
use semctx_index_snapshot::checkpointed_database_path;
use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot};
use semctx_legacy_ts_observe::observation::{
    matches_typescript_python_v2_config, observe_retained_typescript_python_v2,
};
use semctx_verification_state_native::{capture_baseline, verification_state_bytes};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::path::Path;

pub(super) enum Report {
    Status { json: bool },
    Health(HealthFormat),
}

pub(super) enum HealthFormat {
    Text,
    Json,
    Summary,
}

pub(super) struct Candidate {
    anchor: FirstIndexWorkspace,
    config: RetainedInput,
}

impl Candidate {
    pub(super) fn open(root: &Path) -> Option<Self> {
        let anchor = FirstIndexWorkspace::from_root(root).ok()?;
        let config =
            RetainedInput::open(anchor.current_workspace().ok()?, OsStr::new("config.json"))
                .ok()?;
        std::str::from_utf8(&config.bytes)
            .ok()
            .filter(|text| matches_typescript_python_v2_config(text))?;
        Some(Self { anchor, config })
    }

    pub(super) fn read(&self, report: Report) -> Result<(String, i32), Failure> {
        let root = self.anchor.root_path();
        let name = OsStr::new("semctx.db");
        let database = RetainedInput::open(self.anchor.current_workspace()?, name)?;
        let stamp = fstat(database.opened_file())?;
        let prior = capture_baseline(root)?;
        let (stored_metadata, raw) = OrdinaryGeneration::read(root, database.opened_file())?;
        let disk = disk_from_generation(&stored_metadata, raw, ReadPurpose::Existing)?;
        let indexed_at = stored_metadata
            .get("indexed_at")
            .ok_or("missing index time")?;
        expect(
            canonical_recorded_time(indexed_at) && *indexed_at <= verification_time()?,
            "unsupported first TypeScript and Python index timestamp",
        )?;

        let git = clean_git(root)?;
        let head = observe_clean_status(&git.1).map_err(|error| format!("{error:?}"))?;
        let (observed, inputs) = observe_retained_typescript_python_v2(root, indexed_at)?;
        let observed: Value = serde_json::from_str(&observed.json)?;
        let (python_path, python_bytes) = inputs.python_source();
        semctx_python_extract::verify_single_mixed_python_source(
            inputs.config(),
            python_path,
            python_bytes,
            &observed,
        )?;
        let version = tool_version().ok_or("missing tool version")?;
        let prepared = prepare(root, &observed, indexed_at, &version, head, &git.1, &git.2)?;
        expect(
            prepared.seal["repositoryGraphHash"] == disk.graph_hash,
            "TypeScript and Python observations differ from the indexed graph",
        )?;
        let mut rows = prepared.rows;
        rows["metadata"] = serde_json::to_value(prepared.metadata)?;
        let snapshot: IndexSnapshot = serde_json::from_value(rows)?;
        expect(
            record_metadata(&snapshot) == stored_metadata,
            "TypeScript and Python metadata differs from the verified index",
        )?;

        let verification =
            semctx_verify_diff::compute_globs_v2_clean_diff(&git.2, &disk.rows, inputs.config())?;
        expect(
            verification["verdict"] == "PASS",
            "TypeScript and Python clean verification did not pass",
        )?;
        let prior_input = json!({
            "before":git.0,"after":git.0,"analyzedSourceHash":git.0["analyzedSourceHash"],
            "verdict":verification["verdict"],"recordedAt":indexed_at,
        });
        expect(
            prior.bytes() == verification_state_bytes(&prior_input.to_string())?,
            "verification state differs from the first TypeScript and Python checkpoint",
        )?;
        let semantic_hash = prepared.seal["semanticModelHash"].clone();
        let status = status_report(prepared.seal)?;
        expect(
            status["verdict"] == "FRESH",
            "requires a fresh TypeScript and Python index",
        )?;
        let output = match report {
            Report::Status { json: true } => (canonical_json(&status)?, 0),
            Report::Status { json: false } => (
                render_status_text(&status).ok_or("invalid status report")?,
                0,
            ),
            Report::Health(format) => {
                let health = typescript_python_index_health(&status, &disk.plane)?;
                let output = match format {
                    HealthFormat::Json => serde_json::to_string_pretty(&health)?,
                    HealthFormat::Summary => {
                        let projected = project_index_health_data(health, json!({}))?;
                        canonical_json(
                            projected
                                .get("report")
                                .ok_or("missing index-health summary")?,
                        )?
                    }
                    HealthFormat::Text => render_health_text(&health, color_enabled())
                        .ok_or("invalid index-health report")?,
                };
                (output, 2)
            }
        };

        expect(
            clean_git(root)? == git,
            "TypeScript and Python Git inputs changed during status",
        )?;
        inputs.revalidate()?;
        expect(
            observe_empty_model(root).map_err(|error| format!("{error:?}"))? == semantic_hash,
            "TypeScript and Python semantic inputs changed during status",
        )?;
        let workspace = self.anchor.current_workspace()?;
        expect(
            self.config
                .matches(RetainedInput::open(workspace, OsStr::new("config.json"))?)?,
            "TypeScript and Python configuration changed during status",
        )?;
        prior.revalidate(root)?;
        checkpointed_database_path(root).map_err(|error| format!("{error:?}"))?;
        expect(
            database.matches(RetainedInput::open(workspace, name)?)?
                && same_snapshot(&stamp, &fstat(database.opened_file())?),
            "TypeScript and Python SQLite generation changed during status",
        )?;
        Ok(output)
    }
}
