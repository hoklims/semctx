use std::ffi::OsString;
use std::path::Path;

use semctx_canonical::digest_canonical;
use semctx_cli_args::parse_args;
use semctx_index_publication::{IndexedInputs, ObservedInputs, SealInput, assemble_seal};
use semctx_index_snapshot::{
    IndexHealthSnapshot, decode_repository_facts, read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};

use super::{Failure, backend, load_config};
use crate::semantic_slice::indexing::{IndexingSemantics, SemanticReadError};

#[cfg(feature = "native-analysis-preview")]
mod sql_edit;

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|value| value.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&tokens);
    if args.positionals() != ["status"]
        || !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json"))
    {
        return None;
    }
    let root = Path::new(args.flag_string("root").unwrap_or("."));
    Some(match observe(root) {
        Ok(report) => match crate::index_read::render_status(&report, args.flag_bool("json")) {
            Some((report, warning, code)) => {
                println!("{report}");
                if let Some(warning) = warning {
                    eprintln!("{warning}");
                }
                code
            }
            None => super::failure("STORE_ERROR", "cannot render the freshness report"),
        },
        Err(error) => super::failure(
            error
                .downcast_ref::<super::CodedFailure>()
                .map_or("STORE_ERROR", |error| error.code),
            &error.to_string(),
        ),
    })
}

fn unsealed(reason: &str, detail: &str, seal: Value) -> Value {
    json!({
        "schemaVersion": 1, "kind": "control_freshness_status", "basis": "control_index_snapshot_v1",
        "verdict": "UNSEALED", "canRunHighRiskControl": false, "reasons": [reason], "freshnessSeal": seal,
        "explanation": [{"reason": reason, "code": reason, "detail": detail, "remedy":
            if reason == "GIT_STATE_UNAVAILABLE" { Value::Null }
            else if reason == "REPOSITORY_NOT_INITIALIZED" { json!("semctx setup") }
            else if matches!(reason, "SEMANTIC_MODEL_INVALID" | "SEMANTIC_LIFECYCLE_INVALID") { json!("semctx semantic check") }
            else { json!("semctx index --record") }}],
    })
}

pub(crate) fn mcp_report(root: &Path) -> Value {
    match observe(root) {
        Ok(report) => report,
        Err(error) => json!({"readinessError": error
            .downcast_ref::<super::CodedFailure>()
            .map_or("STORE_ERROR", |error| error.code)}),
    }
}

#[cfg(feature = "native-analysis-preview")]
pub(super) enum LiveCapture {
    Compiler {
        inputs: Box<semctx_typescript_index::CapturedAnalysisInputs>,
        model_paths: Vec<String>,
    },
    AuthoredSql(super::authored_sql::Replay),
}

#[cfg(feature = "native-analysis-preview")]
impl LiveCapture {
    // Called after the corresponding native replay. Names in the discovery
    // ledger alone (e.g. legacy exclusions) are never a proof of coverage.
    pub(super) fn v1_inputs(&self) -> std::collections::BTreeSet<&str> {
        match self {
            Self::Compiler {
                inputs,
                model_paths,
            } => inputs.manifest["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|file| file["path"].as_str())
                .chain(model_paths.iter().map(String::as_str))
                .collect(),
            Self::AuthoredSql(sql) => sql.input_paths().collect(),
        }
    }
}

pub(super) struct ObservedStatus {
    pub(super) report: Value,
    pub(super) semantic_input_hash: Option<String>,
    #[cfg(feature = "native-analysis-preview")]
    pub(super) capture: Option<LiveCapture>,
}

impl ObservedStatus {
    fn diagnostic(report: Value, semantic_input_hash: Option<String>) -> Self {
        Self {
            report,
            semantic_input_hash,
            #[cfg(feature = "native-analysis-preview")]
            capture: None,
        }
    }
}

pub(crate) fn observe(root: &Path) -> Result<Value, Failure> {
    observe_with_stale_gate(root, false)
}

pub(super) fn observe_with_stale_gate(
    root: &Path,
    ignore_stale_baseline: bool,
) -> Result<Value, Failure> {
    observe_detailed(root, ignore_stale_baseline).map(|observed| observed.report)
}

#[cfg(feature = "native-analysis-preview")]
#[derive(Clone, Copy)]
enum CaptureMode<'a> {
    Bracketed,
    SingleForReplay,
    VerifiedReplay {
        verified_config: &'a Value,
        verified_capture: &'a semctx_typescript_index::CapturedAnalysisInputs,
    },
}

pub(super) fn observe_detailed(
    root: &Path,
    ignore_stale_baseline: bool,
) -> Result<ObservedStatus, Failure> {
    observe_inputs(root, ignore_stale_baseline, |_| {})
}

#[cfg(feature = "native-analysis-preview")]
pub(super) fn observe_for_replay(
    root: &Path,
    ignore_stale_baseline: bool,
    capture: impl FnOnce(GraphInputs),
) -> Result<ObservedStatus, Failure> {
    observe_inputs_with_mode(
        root,
        ignore_stale_baseline,
        capture,
        CaptureMode::SingleForReplay,
    )
}

#[cfg(feature = "native-analysis-preview")]
pub(super) fn require_unchanged(
    root: &Path,
    ignore_stale_baseline: bool,
    before: &Value,
    semantic: &str,
) -> Result<(), Failure> {
    let after = observe_detailed(root, ignore_stale_baseline)?;
    if after.report != *before
        || after.semantic_input_hash.as_deref().unwrap_or_default() != semantic
    {
        return Err(super::coded(
            "GIT_ERROR",
            "repository changed during native verification",
        ));
    }
    Ok(())
}

#[cfg(feature = "native-analysis-preview")]
pub(super) fn require_unchanged_after_compiler_replay(
    root: &Path,
    ignore_stale_baseline: bool,
    before: &Value,
    semantic: &str,
    verified_config: &Value,
    verified_capture: &semctx_typescript_index::CapturedAnalysisInputs,
) -> Result<(), Failure> {
    let after = observe_inputs_with_mode(
        root,
        ignore_stale_baseline,
        |_| {},
        CaptureMode::VerifiedReplay {
            verified_config,
            verified_capture,
        },
    )?;
    if after.report != *before
        || after.semantic_input_hash.as_deref().unwrap_or_default() != semantic
    {
        return Err(super::coded(
            "GIT_ERROR",
            "repository changed during native verification",
        ));
    }
    Ok(())
}

pub(crate) struct GraphInputs {
    pub(crate) facts: Value,
    pub(crate) model: Value,
    pub(crate) attestation_set_hash: Option<String>,
}

pub(crate) fn observe_graph(root: &Path) -> Result<(Value, Option<GraphInputs>), Failure> {
    let mut inputs = None;
    let status = observe_inputs(root, false, |observed| inputs = Some(observed))?;
    Ok((status.report, inputs))
}

pub(super) fn observe_inputs(
    root: &Path,
    ignore_stale_baseline: bool,
    capture: impl FnOnce(GraphInputs),
) -> Result<ObservedStatus, Failure> {
    observe_inputs_with_mode(
        root,
        ignore_stale_baseline,
        capture,
        #[cfg(feature = "native-analysis-preview")]
        CaptureMode::Bracketed,
    )
}

fn observe_inputs_with_mode(
    root: &Path,
    ignore_stale_baseline: bool,
    capture: impl FnOnce(GraphInputs),
    #[cfg(feature = "native-analysis-preview")] mode: CaptureMode<'_>,
) -> Result<ObservedStatus, Failure> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let config = match load_config(&root) {
        Ok(config) => config,
        Err(error)
            if error
                .downcast_ref::<super::CodedFailure>()
                .is_some_and(|error| error.code == "CONFIG_NOT_FOUND") =>
        {
            return Ok(ObservedStatus::diagnostic(
                unsealed(
                    "REPOSITORY_NOT_INITIALIZED",
                    "no .semctx/config.json: the repository was never set up",
                    Value::Null,
                ),
                None,
            ));
        }
        Err(error) => return Err(error),
    };
    #[cfg(feature = "native-analysis-preview")]
    if let CaptureMode::VerifiedReplay {
        verified_config, ..
    } = mode
        && config != *verified_config
    {
        return Err(super::coded(
            "GIT_ERROR",
            "repository changed during native verification",
        ));
    }
    let needs_tracked_patch = cfg!(feature = "native-analysis-preview") && config["version"] == 1;
    let capture_git = || {
        if needs_tracked_patch {
            semctx_index_publication::capture_index_git_state(&root)
        } else {
            semctx_index_publication::capture_index_git_status(&root)
        }
    };
    #[cfg(not(feature = "native-analysis-preview"))]
    let (git, preloaded_capture, preloaded_snapshot, preloaded_binding) = {
        // Overlap read-only Git capture, SQLite snapshot binding, and initial
        // backend discovery so freshness checks stay under 2s on large
        // monorepos while preserving exact error precedence below.
        let snapshot_res = read_checkpointed_index_health_snapshot(&root);
        let control_raw = snapshot_res
            .as_ref()
            .ok()
            .and_then(|s| s.control_index_snapshot.as_deref());
        let request = json!({"schemaVersion": 1, "operation": "capture", "config": config, "workers": "auto"});
        let pg_ctx = semctx_git_observation::ProcessGroupContext::current();
        let (git_res, capture_res, binding_res) = std::thread::scope(|scope| {
            let capture_handle = control_raw.is_some().then(|| {
                scope.spawn(|| {
                    pg_ctx
                        .run(|| backend::capture(&request).map(|c| (c.input_hash.clone(), Some(c))))
                })
            });
            let git_handle = scope.spawn(|| pg_ctx.run(capture_git));
            let binding_res = match (&snapshot_res, control_raw) {
                (Ok(snap), Some(raw)) => Some(binding(snap, raw).ok()),
                _ => None,
            };
            let git_res = git_handle
                .join()
                .unwrap_or_else(|_| Err(std::io::Error::other("git capture worker panicked")));
            let capture_res = capture_handle.map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err("capture worker panicked".to_owned()))
            });
            (git_res, capture_res, binding_res)
        });
        (
            git_res.map_err(|error| super::coded("GIT_ERROR", error))?,
            capture_res,
            Some(snapshot_res),
            binding_res,
        )
    };
    #[cfg(feature = "native-analysis-preview")]
    let git = capture_git().map_err(|error| super::coded("GIT_ERROR", error))?;
    let (semantics, model) = match IndexingSemantics::read_with_model(&root) {
        Ok((semantics, _)) if semantics.stale_baseline && !ignore_stale_baseline => {
            return Ok(ObservedStatus::diagnostic(
                crate::index_read::stale_baseline_status(),
                None,
            ));
        }
        Ok(semantics) => semantics,
        Err(error) => match error.downcast_ref::<SemanticReadError>() {
            Some(error) => {
                let mut report = unsealed(error.reason, &error.to_string(), Value::Null);
                if let Some(code) = error.code {
                    report["explanation"][0]["code"] = json!(code);
                    if code == "EVIDENCE_BASELINE_INVALID" {
                        report["explanation"][0]["remedy"] = Value::Null;
                    }
                }
                return Ok(ObservedStatus::diagnostic(report, None));
            }
            None => return Err(error),
        },
    };
    let semantic_input_hash = Some(semantics.semantic_input_hash()?);
    #[cfg(not(feature = "native-analysis-preview"))]
    let snapshot = preloaded_snapshot
        .unwrap_or_else(|| read_checkpointed_index_health_snapshot(&root))
        .map_err(|error| format!("{error:?}"))?;
    #[cfg(feature = "native-analysis-preview")]
    let snapshot =
        read_checkpointed_index_health_snapshot(&root).map_err(|error| format!("{error:?}"))?;
    let Some(raw) = snapshot.control_index_snapshot.as_deref() else {
        return Ok(ObservedStatus::diagnostic(
            unsealed(
                "INDEX_SNAPSHOT_MISSING",
                "the index carries no control snapshot (it predates sealing or was built without one)",
                Value::Null,
            ),
            semantic_input_hash,
        ));
    };
    #[cfg(not(feature = "native-analysis-preview"))]
    let resolved_binding = match preloaded_binding {
        Some(Some(bound)) => Ok(bound),
        Some(None) => Err("invalid persisted index binding".into()),
        None => binding(&snapshot, raw),
    };
    #[cfg(feature = "native-analysis-preview")]
    let resolved_binding = binding(&snapshot, raw);
    let (indexed, plane_hash) = match resolved_binding {
        Ok(binding) => binding,
        Err(_) => {
            return Ok(ObservedStatus::diagnostic(
                unsealed(
                    "INDEX_SNAPSHOT_INVALID",
                    "a persisted index record is malformed or no longer bound to its index",
                    Value::Null,
                ),
                semantic_input_hash,
            ));
        }
    };
    let Some(schema) = snapshot
        .schema_version
        .as_deref()
        .and_then(|schema| schema.parse::<u64>().ok())
        .filter(|schema| *schema < (1 << 53))
    else {
        return Ok(ObservedStatus::diagnostic(
            unsealed(
                "STORE_SCHEMA_UNAVAILABLE",
                "the store schema version could not be read",
                Value::Null,
            ),
            semantic_input_hash,
        ));
    };
    let rows = match decode_repository_facts(snapshot.clone()) {
        Ok(rows) => rows,
        Err(_) => {
            return Ok(ObservedStatus::diagnostic(
                unsealed(
                    "INDEX_SNAPSHOT_INVALID",
                    "a persisted repository row is malformed",
                    Value::Null,
                ),
                semantic_input_hash,
            ));
        }
    };
    #[cfg(feature = "native-analysis-preview")]
    let sql = if ignore_stale_baseline {
        None
    } else {
        sql_edit::scope(&root, &config, &git, &snapshot, &indexed)
    };
    #[cfg(feature = "native-analysis-preview")]
    let authored = if config["version"] == 1
        && sql.is_none()
        && !ignore_stale_baseline
        && (semantics.has_versioned_sources()
            || indexed.inputs.semantic_model_hash != semantics.model_hash)
        && !semctx_sql_index::legacy_sql_excluded_by_typescript(&root)
    {
        semctx_sql_index::observe_migration_inputs(&root, &config).ok()
    } else {
        None
    };
    #[cfg(feature = "native-analysis-preview")]
    if matches!(mode, CaptureMode::VerifiedReplay { .. }) && (sql.is_some() || authored.is_some()) {
        return Err(super::coded(
            "GIT_ERROR",
            "repository changed during native verification",
        ));
    }
    let read = |config: Value| {
        #[cfg(feature = "native-analysis-preview")]
        if let Some(paths) = &sql {
            return sql_edit::observe(&root, &config, paths).map(|hash| (hash, None));
        }
        #[cfg(feature = "native-analysis-preview")]
        if let Some(inputs) = &authored {
            if inputs["config"] != config {
                return Err("SQL configuration changed during observation".into());
            }
            semctx_sql_index::revalidate_ordinary_local(&root, inputs)
                .map_err(|e| e.to_string())?;
            return semctx_sql_index::analysis_input_hash(inputs)
                .map(|hash| (hash, None))
                .map_err(|e| e.to_string());
        }
        let request = json!({"schemaVersion": 1, "operation": "capture", "config": config, "workers": "auto"});
        backend::capture(&request).map(|capture| (capture.input_hash.clone(), Some(capture)))
    };
    #[cfg(feature = "native-analysis-preview")]
    let (input_hash, captured) = match mode {
        CaptureMode::VerifiedReplay {
            verified_capture, ..
        } => {
            backend::pinned()
                .and_then(|engine| engine.revalidate_capture(verified_capture))
                .map_err(|error| super::coded("GIT_ERROR", error))?;
            (verified_capture.input_hash.clone(), None)
        }
        CaptureMode::Bracketed | CaptureMode::SingleForReplay => {
            read(config.clone()).map_err(|error| super::coded("INVALID_TASK_INPUT", error))?
        }
    };
    #[cfg(not(feature = "native-analysis-preview"))]
    let (input_hash, captured) = preloaded_capture
        .unwrap_or_else(|| read(config.clone()))
        .map_err(|error| super::coded("INVALID_TASK_INPUT", error))?;
    let current = ObservedInputs {
        repository_root: root
            .to_str()
            .ok_or("invalid repository root")?
            .replace('\\', "/"),
        head_commit: git.head_commit.clone(),
        repository_graph_hash: semctx_index_publication::repository_facts_hash(&rows)?,
        semantic_model_hash: semantics.model_hash.clone(),
        analysis_input_hash: input_hash.clone(),
        working_diff_hash: git.working_diff_hash.clone(),
        plane_a_index_snapshot_hash: plane_hash,
        store_schema_version: schema,
        tool_version: crate::index_read::tool_version().ok_or("missing tool version")?,
    };
    let attestation_set_hash = indexed.attestation_set_hash.clone();
    let seal = assemble_seal(&SealInput { current, indexed })
        .map_err(|error| format!("invalid control seal: {error:?}"))?;
    fn candidates(capture: &semctx_typescript_index::CapturedAnalysisInputs) -> &Value {
        &capture.request["discovery"]["candidates"]
    }
    #[cfg(feature = "native-analysis-preview")]
    let (after_hash, after, capture_mismatch) = match mode {
        CaptureMode::VerifiedReplay {
            verified_capture, ..
        } => {
            let current_config = load_config(&root)?;
            backend::pinned()
                .and_then(|engine| engine.revalidate_capture(verified_capture))
                .map_err(|error| super::coded("GIT_ERROR", error))?;
            (input_hash.clone(), None, current_config != config)
        }
        CaptureMode::SingleForReplay if captured.is_some() => {
            let current_config = load_config(&root)?;
            if let Some(cap) = captured.as_ref() {
                backend::pinned()
                    .and_then(|engine| engine.revalidate_capture(cap))
                    .map_err(|error| super::coded("GIT_ERROR", error))?;
            }
            (input_hash.clone(), captured, current_config != config)
        }
        CaptureMode::Bracketed | CaptureMode::SingleForReplay => {
            let (after_hash, after) =
                read(load_config(&root)?).map_err(|error| super::coded("GIT_ERROR", error))?;
            let mismatch = after.as_ref().map(candidates) != captured.as_ref().map(candidates);
            (after_hash, after, mismatch)
        }
    };
    #[cfg(not(feature = "native-analysis-preview"))]
    let (after_hash, capture_mismatch, after_git, after_snapshot) = {
        let after_config = load_config(&root)?;
        let pg_ctx = semctx_git_observation::ProcessGroupContext::current();
        let (read_res, git_res, snapshot_res) = std::thread::scope(|scope| {
            let git_handle = scope.spawn(|| pg_ctx.run(capture_git));
            let snapshot_handle = scope.spawn(|| {
                read_checkpointed_index_health_snapshot(&root).map_err(|error| format!("{error:?}"))
            });
            let read_res = read(after_config);
            let git_res = git_handle
                .join()
                .unwrap_or_else(|_| Err(std::io::Error::other("git capture worker panicked")));
            let snapshot_res = snapshot_handle
                .join()
                .unwrap_or_else(|_| Err("snapshot worker panicked".to_owned()));
            (read_res, git_res, snapshot_res)
        });
        let (after_hash, after) = read_res.map_err(|error| super::coded("GIT_ERROR", error))?;
        let mismatch = after.as_ref().map(candidates) != captured.as_ref().map(candidates);
        let after_git = git_res.map_err(|error| super::coded("GIT_ERROR", error))?;
        let after_snapshot = snapshot_res.map_err(|error| {
            super::coded(
                "GIT_ERROR",
                format!("index changed during capture: {error}"),
            )
        })?;
        (after_hash, mismatch, after_git, after_snapshot)
    };
    semantics
        .require_current(&root)
        .map_err(|error| super::coded("GIT_ERROR", error))?;
    #[cfg(feature = "native-analysis-preview")]
    let (after_git, after_snapshot) = (
        capture_git().map_err(|error| super::coded("GIT_ERROR", error))?,
        read_checkpointed_index_health_snapshot(&root).map_err(|error| {
            super::coded(
                "GIT_ERROR",
                format!("index changed during capture: {error:?}"),
            )
        })?,
    );
    if after_hash != input_hash
        || capture_mismatch
        || after_git != git
        || after_snapshot != snapshot
    {
        return Err(super::coded(
            "GIT_ERROR",
            "repository inputs changed while freshness was being captured",
        ));
    }
    if [
        "headAtCapture",
        "indexedHeadCommit",
        "workingDiffHash",
        "indexedWorkingDiffHash",
    ]
    .iter()
    .any(|key| seal[*key].is_null())
    {
        return Ok(ObservedStatus::diagnostic(
            unsealed(
                "GIT_STATE_UNAVAILABLE",
                "HEAD or the working diff could not be captured, at sealing time or now",
                seal,
            ),
            semantic_input_hash,
        ));
    }
    let report = crate::index_read::status_report(seal)?;
    // SQL-only edits can explain a stale seal. They supply neither a compiler
    // capture nor a graph to any decision requiring current evidence.
    #[cfg(feature = "native-analysis-preview")]
    if sql.is_some() || authored.is_some() && report["verdict"] != "FRESH" {
        if report["verdict"] != "STALE" || report["canRunHighRiskControl"] != false {
            return Err(super::coded(
                "GIT_ERROR",
                "expected a stale SQL observation",
            ));
        }
        return Ok(ObservedStatus::diagnostic(report, semantic_input_hash));
    }
    #[cfg(feature = "native-analysis-preview")]
    let live = if let Some(observation) = authored {
        let verified = semantics
            .authored_sql_capture(&root, &model, git.head_commit.as_deref())
            .filter(|s| {
                s["files"] == observation["files"] && s["candidates"] == observation["candidates"]
            })
            .and_then(|sources| {
                super::authored_sql::Inputs {
                    root: &root,
                    config: &config,
                    git: &git,
                    semantics: &semantics,
                    model: &model,
                    sources: &sources,
                }
                .replay(&report["freshnessSeal"])
                .ok()
            });
        let Some(proof) = verified else {
            return Ok(ObservedStatus::diagnostic(
                unsealed(
                    "INDEX_SNAPSHOT_INVALID",
                    "the authored SQL index could not be reproduced",
                    Value::Null,
                ),
                semantic_input_hash,
            ));
        };
        Some(LiveCapture::AuthoredSql(proof))
    } else {
        after.map(|captured| LiveCapture::Compiler {
            inputs: Box::new(captured),
            model_paths: semantics.versioned_paths().map(str::to_owned).collect(),
        })
    };
    // Keep graph projection bound to the exact inputs checked above, including the
    // versioned model rather than the mutable active-change pointer.
    capture(GraphInputs {
        facts: rows,
        model,
        attestation_set_hash,
    });
    Ok(ObservedStatus {
        report,
        semantic_input_hash,
        // Move the last live capture into this observation only. The replay
        // still checks the physical inputs and repeats compiler discovery.
        #[cfg(feature = "native-analysis-preview")]
        capture: live,
    })
}

pub(super) fn binding(
    snapshot: &IndexHealthSnapshot,
    raw: &str,
) -> Result<(IndexedInputs, String), Failure> {
    let indexed: IndexedInputs = serde_json::from_str(raw)?;
    let plane: Value = serde_json::from_str(
        snapshot
            .plane_a_index_snapshot
            .as_deref()
            .ok_or("missing Plane A snapshot")?,
    )?;
    let registry: Value = serde_json::from_str(
        snapshot
            .unresolved_reference_index
            .as_deref()
            .ok_or("missing unresolved references")?,
    )?;
    let observed: Value = serde_json::from_str(
        snapshot
            .observed_hunk_index
            .as_deref()
            .ok_or("missing observed hunks")?,
    )?;
    let plane_hash = digest_canonical(&plane)?;
    let mut observed_payload = observed.clone();
    observed_payload
        .as_object_mut()
        .ok_or("invalid observed hunks")?
        .remove("indexHash");
    let attestation_hash = super::attestations::set_hash(snapshot.attestation_index.as_deref())?;
    if indexed.schema_version != 2
        || !crate::index_read::canonical_recorded_time(&indexed.captured_at)
        || plane["schemaVersion"] != 1
        || plane["capturedAt"] != indexed.captured_at
        || plane["sidecarDigest"] != digest_canonical(&plane["sidecar"])?
        || plane["workspaceDigest"] != digest_canonical(&plane["workspace"])?
        || plane_hash != indexed.inputs.plane_a_index_snapshot_hash
        || registry["schemaVersion"] != 1
        || registry["kind"] != "plane_a_unresolved_reference_index"
        || !registry["references"].is_array()
        || registry["indexHash"] != digest_canonical(&registry["references"])?
        || plane["unresolvedReferenceIndexHash"] != registry["indexHash"]
        || observed["schemaVersion"] != 1
        || !observed["hunks"].is_array()
        || observed["repositoryIdentity"]
            .as_str()
            .is_none_or(|identity| identity.is_empty())
        || observed["indexHash"] != digest_canonical(&observed_payload)?
        || observed["indexHash"] != indexed.observed_hunk_index_hash
        || observed["workingDiffHash"] != json!(indexed.inputs.working_diff_hash)
        || (snapshot.attestation_index.is_some() && attestation_hash.is_none())
        || attestation_hash != indexed.attestation_set_hash
    {
        return Err("invalid persisted index binding".into());
    }
    Ok((indexed, plane_hash))
}
