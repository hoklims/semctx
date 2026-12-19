mod guards;
mod history;
mod launchers;
mod observations;
mod qualified;
mod record;
mod source;

use super::{Failure, backend, coded, health, load_config, status};
use crate::verify_clean::{
    Format, format_and_failure_threshold, render_github_source, render_text_source,
    verification_exit,
};
use crate::{index_read, report_output};
use semctx_canonical::digest_canonical;
use semctx_cli_args::parse_args;
use semctx_index_publication::canonical_repository_path;
use semctx_index_snapshot::{
    ReadinessError, decode_repository_facts, read_checkpointed_index_health_snapshot,
};
use semctx_observed_diff::{ParsedDiffChanges, parse_unified_diff_changes};
use semctx_verify_diff::{NodeRangeSide, compute_diff};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

const ADMISSIBLE_STATUS_REASONS: &[&str] = &[
    "WORKING_DIFF_MISMATCH",
    "WORKING_TREE_DIRTY",
    "ANALYSIS_INPUT_MISMATCH",
    "SEMANTIC_MODEL_INVALID",
    "SEMANTIC_LIFECYCLE_INVALID",
    "SEMANTIC_MODEL_MISMATCH",
    "TOOL_VERSION_MISMATCH",
];

struct VerificationOutcome {
    report: Value,
    semantic_policy: Value,
    impacted_nodes: usize,
    source_label: String,
    head_sha: String,
    diff_bytes: Vec<u8>,
    seal: Value,
}

pub(super) struct RecoveryVerificationOutcome {
    pub(super) report: Value,
    pub(super) head_sha: String,
    pub(super) diff_bytes: Vec<u8>,
    pub(super) seal: Value,
    pub(super) analyzed_snapshot_hash: String,
    pub(super) analyzed_facts_hash: String,
    pub(super) analyzed_config_hash: String,
    pub(super) analyzed_semantic_hash: String,
}

pub(crate) fn run(raw_args: &[OsString]) -> Option<i32> {
    let tokens = raw_args
        .iter()
        .map(|value| value.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&tokens);
    if args.positionals() != ["verify", "diff"] || args.flag_bool("help") {
        return None;
    }
    let root_arg = match args.flag_string("root") {
        Some("") => {
            return Some(emit_error(&coded(
                "INVALID_TASK_INPUT",
                "--root cannot be empty",
            )));
        }
        Some(path) if path.starts_with('-') => {
            return Some(emit_error(&coded(
                "INVALID_TASK_INPUT",
                "invalid --root value",
            )));
        }
        Some(path) => Path::new(path),
        None => Path::new("."),
    };
    let output_path = args.flag_string("output").map(Path::new);
    if output_path == Some(Path::new("")) {
        return Some(emit_error(&coded(
            "INVALID_TASK_INPUT",
            "--output cannot be empty",
        )));
    }
    let Some((format, fail_on)) = format_and_failure_threshold(&args) else {
        return Some(emit_error(&coded(
            "INVALID_TASK_INPUT",
            "invalid --format or --fail-on option",
        )));
    };
    let spec = match source::parse_cli_source(&args) {
        Ok(spec) => spec,
        Err(error) => return Some(emit_error(&error)),
    };
    let record_flag = args.flag_bool("record");
    if record_flag && (!matches!(spec, source::SourceSpec::WorkingTree) || output_path.is_some()) {
        return Some(emit_error(&coded(
            "INVALID_TASK_INPUT",
            "--record is only valid for the working tree without --output",
        )));
    }
    let canonical_root = match canonical_repository_path(root_arg) {
        Ok(path) => path,
        Err(error) => {
            let code = if !root_arg.exists() {
                "CONFIG_NOT_FOUND"
            } else {
                "GIT_ERROR"
            };
            return Some(emit_error(&coded(code, error)));
        }
    };
    // Reject invalid destinations before range analysis can start a companion.
    // The destination is checked again at publication in case the path changed.
    if let Some(requested) = output_path
        && let Err(error) = validate_output_path(&canonical_root, requested)
    {
        return Some(emit_error(&error));
    }
    let record_ctx = if record_flag {
        match record::capture_before(&canonical_root) {
            Ok(ctx) => Some(ctx),
            Err(error) => return Some(emit_error(&error)),
        }
    } else {
        None
    };
    Some(match execute_verify(root_arg, spec, true) {
        Ok(outcome) => {
            let mut recorded_line = None;
            if let Some(ctx) = record_ctx {
                let verdict = outcome.report["verdict"].as_str().unwrap_or("BLOCK");
                match record::publish_baseline(
                    &canonical_root,
                    &ctx,
                    &outcome.head_sha,
                    &outcome.diff_bytes,
                    verdict,
                    &outcome.seal,
                ) {
                    Ok(path) if matches!(format, Format::Text) => {
                        recorded_line = Some(format!("recorded verification state -> {path}"));
                    }
                    Ok(_) => {}
                    Err(error) => return Some(emit_error(&error)),
                }
            }
            render_cli_outcome(
                root_arg,
                &outcome,
                format,
                fail_on,
                output_path,
                recorded_line.as_deref(),
            )
        }
        Err(error) => emit_error(&error),
    })
}

pub(crate) fn run_pre_commit_record(root: &Path, reason: &str) -> Result<i32, Failure> {
    let canonical_root = canonical_repository_path(root)?;
    let ctx = record::capture_before(&canonical_root)?;
    let outcome = execute_verify(&canonical_root, source::SourceSpec::WorkingTree, true)?;
    let verdict = outcome.report["verdict"].as_str().unwrap_or("BLOCK");
    let recorded_path = record::publish_baseline(
        &canonical_root,
        &ctx,
        &outcome.head_sha,
        &outcome.diff_bytes,
        verdict,
        &outcome.seal,
    )?;
    println!(
        "\npre-commit: {reason} — recorded a new verification of the tree about to be committed"
    );
    if let Some((stdout, stderr)) = render_text_source(
        &outcome.report,
        outcome.impacted_nodes,
        index_read::color_enabled(),
        &outcome.source_label,
    ) {
        println!("{stdout}");
        if let Some(stderr) = stderr {
            eprintln!("{stderr}");
        }
    }
    println!("recorded verification state -> {recorded_path}");
    Ok(verification_exit(verdict, "block"))
}

pub(crate) fn verify_diff_for_command(
    root: &Path,
    base: Option<&str>,
    head: Option<&str>,
    staged: bool,
    from_file: Option<&str>,
    provided_diff: Option<&str>,
) -> Result<(Value, Value), Failure> {
    let spec = if let Some(diff) = provided_diff {
        source::SourceSpec::Provided {
            diff: diff.to_owned(),
        }
    } else if let Some(file) = from_file {
        source::SourceSpec::FromFile {
            path: PathBuf::from(file),
            head: head.map(str::to_owned),
        }
    } else if staged {
        source::SourceSpec::Staged
    } else if let Some(base) = base {
        source::SourceSpec::Range {
            base: base.to_owned(),
            head: head.unwrap_or("HEAD").to_owned(),
        }
    } else if let Some(head) = head {
        source::SourceSpec::Range {
            base: format!("{head}~1"),
            head: head.to_owned(),
        }
    } else {
        source::SourceSpec::WorkingTree
    };
    let outcome = execute_verify(root, spec, true)?;
    Ok((outcome.report, outcome.semantic_policy))
}

pub(crate) fn mcp_report(root: &Path, request: &Value) -> Value {
    let spec = match request["gitDiff"].as_str() {
        Some(diff) => source::SourceSpec::Provided {
            diff: diff.to_owned(),
        },
        None => source::SourceSpec::WorkingTree,
    };
    match execute_verify(root, spec, false) {
        Ok(outcome) => outcome.report,
        Err(error) => json!({
            "readinessError": error_code(&error),
            "message": error.to_string(),
        }),
    }
}

pub(super) fn verify_for_recovery(root_arg: &Path) -> Result<RecoveryVerificationOutcome, Failure> {
    let (_, recovery) =
        execute_verify_inner(root_arg, source::SourceSpec::WorkingTree, true, true)?;
    Ok(recovery)
}

fn execute_verify(
    root_arg: &Path,
    spec: source::SourceSpec,
    detailed_store_errors: bool,
) -> Result<VerificationOutcome, Failure> {
    let (outcome, _) = execute_verify_inner(root_arg, spec, detailed_store_errors, false)?;
    Ok(outcome)
}

fn execute_verify_inner(
    root_arg: &Path,
    spec: source::SourceSpec,
    detailed_store_errors: bool,
    recovery_mode: bool,
) -> Result<(VerificationOutcome, RecoveryVerificationOutcome), Failure> {
    let root = canonical_repository_path(root_arg).map_err(|error| {
        if !root_arg.exists() {
            coded("CONFIG_NOT_FOUND", error)
        } else {
            coded("GIT_ERROR", error)
        }
    })?;
    let config = load_config(&root)?;
    let analyzed_config_hash =
        digest_canonical(&config).map_err(|error| coded("INTERNAL_ERROR", error))?;
    let snapshot = read_checkpointed_index_health_snapshot(&root)
        .map_err(|error| map_readiness_error(error, detailed_store_errors))?;
    let analyzed_snapshot_hash = digest_canonical(&json!(snapshot.control_index_snapshot))
        .map_err(|error| coded("INTERNAL_ERROR", error))?;
    let unresolved_info = check_unresolved_references(&snapshot);
    let rows = decode_repository_facts(snapshot).map_err(|error| coded("STORE_ERROR", error))?;
    let analyzed_facts_hash = semctx_index_publication::repository_facts_hash(&rows)
        .map_err(|error| coded("INTERNAL_ERROR", error))?;
    let is_qualified_profile = qualified::is_qualified(&config);
    let staged = matches!(spec, source::SourceSpec::Staged);
    let is_staged_or_range = matches!(
        spec,
        source::SourceSpec::Staged | source::SourceSpec::Range { .. }
    );
    if is_qualified_profile {
        qualified::check_git_version(&root, is_staged_or_range)?;
    }
    let resolved = source::resolve_source(&root, spec)?;
    let parsed = parse_unified_diff_changes(&resolved.diff)
        .map_err(|error| coded("INVALID_TASK_INPUT", error))?;
    let side = if resolved.range.is_some() || is_qualified_profile {
        NodeRangeSide::New
    } else {
        NodeRangeSide::Old
    };
    let co_change_paths: Vec<String> = parsed.files.iter().map(|file| file.path.clone()).collect();
    let mut removed = history::RemovedPaths::from_git(&config, &resolved, &parsed);
    // Neither end of a Git move is an unrelated historical co-change.
    let co_change_paths = if removed.is_empty() {
        co_change_paths
    } else {
        parsed.scope_paths.clone()
    };
    let co_changes = resolved
        .co_change_head
        .as_deref()
        .filter(|_| !co_change_paths.is_empty())
        .and_then(|head| crate::verify_clean::range::co_changes(&root, &co_change_paths, head))
        .unwrap_or_default();
    let mut computed = compute_diff(&resolved.diff, &rows, &config, side, &co_changes)
        .map_err(|error| coded("INVALID_TASK_INPUT", error))?;
    let report = &mut computed.report;
    report["base"] = json!(resolved.base);
    report["head"] = json!(resolved.head);
    report["mergeBase"] = json!(resolved.merge_base);
    report["range"] = json!(resolved.range);
    // A Git move has two paths even when another file supplies the only
    // content hunk. Later proof filtering must not erase either endpoint.
    if resolved.provenance == source::Provenance::Proven && !is_qualified_profile {
        report["changedFiles"] = json!(parsed.scope_paths);
    }

    let base = resolved.merge_base.as_deref().or_else(|| {
        resolved
            .resolved_head_sha
            .as_deref()
            .filter(|_| !removed.is_empty())
    });
    let independent_range = cfg!(feature = "native-analysis-preview")
        && !recovery_mode
        && resolved.range.is_some()
        && resolved.provenance == source::Provenance::Proven
        && base.is_some()
        && config.get("analysisProfile").is_none()
        && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1);
    let observed_status = observations::read(
        independent_range,
        || {
            let Some(merge_base) = base else {
                return Ok(());
            };
            guards::apply_lost_guards(
                &root,
                &config,
                merge_base,
                &rows,
                &parsed,
                report,
                &mut removed,
            )
        },
        || {
            #[cfg(feature = "native-analysis-preview")]
            {
                status::observe_for_replay(&root, recovery_mode, |_| {})
            }
            #[cfg(not(feature = "native-analysis-preview"))]
            {
                status::observe_detailed(&root, recovery_mode)
            }
        },
    )?;
    let status_report = &observed_status.report;
    let analyzed_semantic_hash = observed_status
        .semantic_input_hash
        .as_deref()
        .unwrap_or_default();
    disclose_unresolved_unknowns(report, &unresolved_info);
    #[cfg(feature = "native-analysis-preview")]
    let checkout = RangeCheckout::observe(&root, &config, status_report, &resolved);
    let extra_breaks = apply_binding_gate(
        report,
        status_report,
        &resolved,
        &unresolved_info,
        #[cfg(feature = "native-analysis-preview")]
        checkout.as_ref(),
    );
    if !removed.all_absent(&root) {
        removed = history::RemovedPaths::default();
        append_finding(
            report,
            json!({
                "rule":"index_binding_stale","tier":"strict","severity":"block",
                "message":"A path removed by Git is still present or inaccessible in the working tree. Resolve the conflicting file and reindex.",
                "nodeIds":[],"locations":[]
            }),
        );
    }
    #[cfg(feature = "native-analysis-preview")]
    let check_staged_working_tree = staged;
    #[cfg(not(feature = "native-analysis-preview"))]
    let check_staged_working_tree = staged && !removed.is_empty();
    if check_staged_working_tree {
        let same = semctx_git_observation::git_output(
            &root,
            &[
                "diff",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "--",
                ".",
            ],
            4096,
        )
        .is_ok_and(|o| o.status.success() && o.stderr.is_empty());
        if !same {
            removed = history::RemovedPaths::default();
            append_finding(
                report,
                json!({
                    "rule":"index_binding_stale","tier":"strict","severity":"block",
                    "message":"Staged sources differ from the working files used by the native analyzer.",
                    "nodeIds":[],"locations":[]
                }),
            );
        }
    }
    if !extra_breaks.is_empty()
        || status_report["canRunHighRiskControl"] != true
        || status_report["freshnessSeal"]["indexedHeadCommit"].as_str()
            != resolved.resolved_head_sha.as_deref()
        || status_report["freshnessSeal"]["repositoryGraphHash"] != analyzed_facts_hash
    {
        removed = history::RemovedPaths::default();
    }
    #[cfg(feature = "native-analysis-preview")]
    if config["version"] == 1 && extra_breaks.is_empty() {
        let expected = status_report["freshnessSeal"]["analysisInputHash"].as_str();
        if expected.is_none() {
            // Semantic preflight can stop before source capture. Preserve the
            // refusal and its actual cause instead of reporting a parse error.
            let reason = status_report["explanation"][0]["code"]
                .as_str()
                .unwrap_or("UNSEALED");
            append_finding(
                report,
                json!({
                    "rule":"analysis_scope_incomplete","tier":"strict","severity":"block",
                    "message":format!("No current analysis input hash is available ({reason}). Run semctx status --json and resolve the reported issue before verification."),
                    "nodeIds":[],"locations":[]
                }),
            );
        } else if status_report["reasons"]
            .as_array()
            .is_some_and(|reasons| reasons.iter().any(|r| r == "ANALYSIS_INPUT_MISMATCH"))
        {
            // A failed indexing attempt preserves the previous good database.
            // Validate the edited sources before using that preimage for impact.
            let current = backend::capture(
                &json!({"schemaVersion":1,"operation":"capture","config":config,"workers":"auto"}),
            )
            .and_then(|capture| {
                if Some(capture.input_hash.as_str()) != expected {
                    return Err("analysis inputs changed during verification".into());
                }
                backend::extract(&capture.request)
            });
            if current.is_ok() {
                // Edited sources do not reproduce the preimage. Check its
                // stored binding and the rows actually used for impact.
                let previous = health::observe_with_status_mode(
                    &root,
                    recovery_mode,
                    Some(&observed_status),
                    false,
                )?;
                if previous.report["binding"]["status"] != "valid"
                    || status_report["freshnessSeal"]["indexedRepositoryGraphHash"]
                        != analyzed_facts_hash
                {
                    append_finding(
                        report,
                        json!({
                            "rule":"analysis_scope_incomplete","tier":"strict","severity":"block",
                            "message":"The stored pre-edit analysis is inconsistent. Reindex before verification.",
                            "nodeIds":[],"locations":[]
                        }),
                    );
                }
            } else {
                append_finding(
                    report,
                    json!({
                        "rule":"analysis_scope_incomplete","tier":"strict","severity":"block",
                        "message":"The current sources could not be analyzed. Correct the source and reindex before verification.",
                        "nodeIds":[],"locations":[]
                    }),
                );
            }
        } else if status_report["canRunHighRiskControl"] == true {
            // A fresh seal establishes input identity, not that the pinned
            // compiler produced the snapshot used to compute this diff.
            let observation = health::observe_with_status_mode(
                &root,
                recovery_mode,
                Some(&observed_status),
                resolved.range.is_none() || checkout.is_some(),
            )?;
            if status_report["freshnessSeal"]["repositoryGraphHash"] != analyzed_facts_hash
                || !observation.reproduced
                || observation.report["binding"]["status"] != "valid"
            {
                block_unreproduced_analysis(report);
            } else {
                let current = observed_status
                    .capture
                    .as_ref()
                    .ok_or("missing replayed v1 inputs")?
                    .v1_inputs();
                let outside = collect_scope_paths(&parsed)
                    .into_iter()
                    .filter(|path| {
                        !current.contains(path.as_str()) && !removed.covers_v1(path, &current)
                    })
                    .collect();
                push_preflight_findings(report, outside, BTreeSet::new(), None);
                removed.disclose(report, &rows, None, None);
            }
        } else {
            append_finding(
                report,
                json!({
                    "rule":"analysis_scope_incomplete","tier":"strict","severity":"block",
                    "message":"The working tree or verification inputs changed since indexing. Reindex before verification.",
                    "nodeIds":[],"locations":[]
                }),
            );
        }
    }
    if config["version"] == 2 {
        let prior = cfg!(feature = "native-analysis-preview").then_some(&observed_status);
        #[cfg(feature = "native-analysis-preview")]
        let allow_working_tree = resolved.range.is_none() || checkout.is_some();
        let health_report = health::observe_with_status_mode(
            &root,
            recovery_mode,
            prior,
            #[cfg(feature = "native-analysis-preview")]
            allow_working_tree,
        )?;
        let bound_range = (extra_breaks.is_empty()
            && status_report["verdict"] == "FRESH"
            && status_report["canRunHighRiskControl"] == true
            && status_report["freshnessSeal"]["indexedHeadCommit"]
                .as_str()
                .is_some()
            && status_report["freshnessSeal"]["indexedHeadCommit"].as_str()
                == resolved.resolved_head_sha.as_deref())
        .then_some(&resolved);
        #[cfg(feature = "native-analysis-preview")]
        let can_disclose_removed =
            health_report.reproduced && health_report.report["binding"]["status"] == "valid";
        #[cfg(not(feature = "native-analysis-preview"))]
        let can_disclose_removed = health_report.report["binding"]["status"] == "valid"
            && health_report.report["freshness"]["canRunHighRiskControl"] == true;
        if can_disclose_removed {
            removed.disclose(
                report,
                &rows,
                health_report.report["candidates"]
                    .as_array()
                    .map(Vec::as_slice),
                health_report.report["evaluations"]["decisions"]
                    .as_array()
                    .map(Vec::as_slice),
            );
        }
        apply_health_preflight(
            report,
            &root,
            &config,
            &health_report,
            &parsed,
            bound_range,
            &removed,
        )?;
        if is_qualified_profile {
            let qctx = qualified::QualifiedContext {
                root: &root,
                config: &config,
                resolved: &resolved,
                parsed: &parsed,
                status_before: status_report,
                health_report: &health_report.report,
                extra_breaks: &extra_breaks,
                ignore_stale_baseline: recovery_mode,
            };
            qualified::apply_qualified_admission(report, &qctx)?;
        }
    }
    if !removed.all_absent(&root) {
        return Err(coded(
            "GIT_ERROR",
            "a removed path reappeared during native verification",
        ));
    }
    #[cfg(feature = "native-analysis-preview")]
    if let Some(before) = checkout {
        status::require_unchanged(&root, recovery_mode, status_report, analyzed_semantic_hash)?;
        if RangeCheckout::observe(&root, &config, status_report, &resolved).as_ref()
            != Some(&before)
        {
            return Err(coded(
                "GIT_ERROR",
                "checkout changed during range verification",
            ));
        }
    }
    recompute_summary_and_verdict(report);

    let resolved_head = resolved
        .resolved_head_sha
        .clone()
        .unwrap_or_else(|| resolved.head.clone());
    let recovery = RecoveryVerificationOutcome {
        report: computed.report.clone(),
        head_sha: resolved_head.clone(),
        diff_bytes: resolved.diff.clone(),
        seal: status_report["freshnessSeal"].clone(),
        analyzed_snapshot_hash,
        analyzed_facts_hash,
        analyzed_config_hash,
        analyzed_semantic_hash: analyzed_semantic_hash.to_owned(),
    };
    let outcome = VerificationOutcome {
        report: computed.report,
        semantic_policy: config["semantic"].clone(),
        impacted_nodes: computed.impacted_nodes,
        source_label: resolved.label,
        head_sha: resolved_head,
        diff_bytes: resolved.diff,
        seal: status_report["freshnessSeal"].clone(),
    };
    Ok((outcome, recovery))
}

enum UnresolvedStatus {
    Absent,
    Valid(Vec<String>),
    Broken(&'static str),
}

fn check_unresolved_references(
    snapshot: &semctx_index_snapshot::IndexHealthSnapshot,
) -> UnresolvedStatus {
    let expected_hash = snapshot
        .plane_a_index_snapshot
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|plane| {
            plane
                .get("unresolvedReferenceIndexHash")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let Some(raw_registry) = snapshot.unresolved_reference_index.as_deref() else {
        return if expected_hash.is_some() {
            UnresolvedStatus::Broken("UNRESOLVED_REFERENCE_INDEX_MISSING")
        } else {
            UnresolvedStatus::Absent
        };
    };
    let Ok(registry) = serde_json::from_str::<Value>(raw_registry) else {
        return UnresolvedStatus::Broken("UNRESOLVED_REFERENCE_INDEX_INVALID");
    };
    let Some(refs) = registry["references"].as_array() else {
        return UnresolvedStatus::Broken("UNRESOLVED_REFERENCE_INDEX_INVALID");
    };
    let Ok(actual_hash) = digest_canonical(&registry["references"]) else {
        return UnresolvedStatus::Broken("UNRESOLVED_REFERENCE_INDEX_INVALID");
    };
    if registry["schemaVersion"] != 1
        || registry["kind"] != "plane_a_unresolved_reference_index"
        || registry["indexHash"] != actual_hash
        || expected_hash
            .as_deref()
            .is_some_and(|expected| expected != actual_hash)
    {
        return UnresolvedStatus::Broken("UNRESOLVED_REFERENCE_HASH_MISMATCH");
    }
    let mut formatted = Vec::with_capacity(refs.len());
    for entry in refs {
        let (Some(from), Some(kind), Some(missing)) = (
            entry["from"].as_str(),
            entry["kind"].as_str(),
            entry["missing"].as_str(),
        ) else {
            return UnresolvedStatus::Broken("UNRESOLVED_REFERENCE_INDEX_INVALID");
        };
        formatted.push(format!("{from} -({kind})-> {missing}"));
    }
    UnresolvedStatus::Valid(formatted)
}

fn disclose_unresolved_unknowns(report: &mut Value, status: &UnresolvedStatus) {
    if let UnresolvedStatus::Valid(entries) = status
        && !entries.is_empty()
    {
        append_unknown(
            report,
            format!(
                "Authored references name targets this repository does not contain: {}.",
                entries.join("; ")
            ),
        );
    }
}

// This witness can only explain a configured checkout conversion on an
// already bound committed range. Never substitute a different status or seal.
#[cfg(feature = "native-analysis-preview")]
#[derive(PartialEq)]
pub(super) struct RangeCheckout(Value);

#[cfg(feature = "native-analysis-preview")]
impl RangeCheckout {
    fn observe(
        root: &Path,
        config: &Value,
        status: &Value,
        resolved: &source::ResolvedSource,
    ) -> Option<Self> {
        let head = resolved.resolved_head_sha.as_deref()?;
        let seal = &status["freshnessSeal"];
        if !cfg!(windows)
            || resolved.range.is_none()
            || resolved.provenance != source::Provenance::Proven
            || config.get("analysisProfile").is_some()
            || !(config["version"] == 1 && config.get("selectionMode").is_none()
                || config["version"] == 2 && config["selectionMode"] == "globs-v1")
            || status["verdict"] != "DIRTY_KNOWN"
            || status["reasons"] != json!(["WORKING_TREE_DIRTY"])
            || status["canRunHighRiskControl"] != true
            || seal["indexedHeadCommit"] != head
            || seal["headAtCapture"] != head
            || !seal["analysisInputHash"].is_string()
            || seal["analysisInputHash"] != seal["indexedAnalysisInputHash"]
        {
            return None;
        }
        // The existing reader verifies every tracked file, including the
        // LF blob and the raw bytes produced by Git for CRLF checkouts.
        let state = semctx_verification_state_native::capture_clean_git_state(root).ok()?;
        (state["headCommit"] == head
            && state["contentStateHash"].is_string()
            && state["repositoryStateHash"].is_string()
            && state["indexStateHash"] == state["headTreeHash"]
            && state["repositoryStateHash"] == state["indexStateHash"])
            .then_some(Self(state))
    }
}

fn apply_binding_gate(
    report: &mut Value,
    status: &Value,
    resolved: &source::ResolvedSource,
    unresolved: &UnresolvedStatus,
    #[cfg(feature = "native-analysis-preview")] checkout: Option<&RangeCheckout>,
) -> Vec<String> {
    let mut breaks = Vec::new();
    #[cfg(feature = "native-analysis-preview")]
    if resolved.range.is_some() && status["verdict"] != "FRESH" && checkout.is_none() {
        let reason = if status["verdict"] == "UNSEALED" {
            "CURRENT_STATE_UNSEALED"
        } else {
            "CURRENT_STATE_STALE"
        };
        breaks.push(reason.to_owned());
    }
    match resolved.provenance {
        source::Provenance::Absent => breaks.push("SOURCE_IDENTITY_ABSENT".to_owned()),
        source::Provenance::Unproven => breaks.push("SOURCE_IDENTITY_UNPROVEN".to_owned()),
        source::Provenance::Proven => {}
    }
    if let UnresolvedStatus::Broken(reason) = unresolved {
        breaks.push((*reason).to_owned());
    }
    let mut admissible = Vec::new();
    if let Some(reasons) = status["reasons"].as_array() {
        for reason in reasons.iter().filter_map(Value::as_str) {
            if ADMISSIBLE_STATUS_REASONS.contains(&reason) {
                admissible.push(reason.to_owned());
            } else {
                breaks.push(reason.to_owned());
            }
        }
    }
    if resolved.provenance == source::Provenance::Proven
        && let (Some(actual_head), Some(indexed_head)) = (
            resolved.resolved_head_sha.as_deref(),
            status["freshnessSeal"]["indexedHeadCommit"].as_str(),
        )
        && actual_head != indexed_head
        && !breaks.iter().any(|reason| reason == "HEAD_MISMATCH")
    {
        breaks.push("ANALYZED_COMMIT_MISMATCH".to_owned());
    }
    if !breaks.is_empty() {
        prepend_finding(
            report,
            json!({
                "rule": "index_binding_stale",
                "tier": "strict",
                "severity": "block",
                "message": format!(
                    "Index binding cannot cover this verification ({}). Run semctx index and retry.",
                    breaks.join(", ")
                ),
                "nodeIds": [],
                "locations": [],
            }),
        );
        return breaks;
    }
    if status["canRunHighRiskControl"] != true {
        let verdict = status["verdict"].as_str().unwrap_or("UNSEALED");
        let detail = if admissible.is_empty() {
            verdict.to_owned()
        } else {
            format!("{verdict}: {}", admissible.join(", "))
        };
        let has_lifecycle = admissible
            .iter()
            .any(|reason| reason == "SEMANTIC_LIFECYCLE_INVALID");
        let remedy = if has_lifecycle {
            let stale = status["explanation"].as_array().is_some_and(|entries| {
                entries
                    .iter()
                    .any(|entry| entry["code"] == "EVIDENCE_BASELINE_STALE")
            });
            if stale {
                " Run semctx semantic check; for EVIDENCE_BASELINE_STALE, recover with semctx index --record."
            } else {
                " Run semctx semantic check."
            }
        } else {
            ""
        };
        append_unknown(
            report,
            format!(
                "Could not confirm index binding ({detail}); impact is reported without a freshness proof.{remedy}"
            ),
        );
    }
    Vec::new()
}

#[cfg(feature = "native-analysis-preview")]
fn block_unreproduced_analysis(report: &mut Value) {
    append_finding(
        report,
        json!({
            "rule":"analysis_scope_incomplete","tier":"strict","severity":"block",
            "message":"The stored native analysis could not be reproduced on the current repository. Reindex before verification.",
            "nodeIds":[],"locations":[]
        }),
    );
}

fn apply_health_preflight(
    report: &mut Value,
    root: &Path,
    config: &Value,
    observation: &health::Observation,
    parsed: &ParsedDiffChanges,
    bound_range: Option<&source::ResolvedSource>,
    removed: &history::RemovedPaths,
) -> Result<(), Failure> {
    let health = &observation.report;
    // Even a valid historical binding cannot authorize excluded or empty diffs.
    #[cfg(feature = "native-analysis-preview")]
    if !observation.reproduced || health["binding"]["status"] != "valid" {
        block_unreproduced_analysis(report);
        return Ok(());
    }
    let Some(candidates) = health["candidates"].as_array() else {
        return Ok(());
    };
    let health_ok = health["binding"]["status"] == "valid"
        && health["freshness"]["canRunHighRiskControl"] == true;
    let decisions = health["evaluations"]["decisions"]
        .as_array()
        .map(Vec::as_slice);
    let expected_paths = collect_scope_paths(parsed);
    let missing_any = expected_paths.iter().any(|path| {
        // The current health replay already rechecked the seal. A proven
        // preimage, confirmed absent before and after the replay, does not
        // require rediscovering the live workspace a second time.
        if health_ok && removed.covers_preimage(path, candidates, decisions) {
            return false;
        }
        !candidates.iter().any(|entry| entry["path"] == *path)
    });
    let live_candidates = if missing_any {
        discover_live_candidates(root, config)?
    } else {
        Vec::new()
    };

    // This evidence only covers a complete, otherwise undiscovered generated
    // set. Never replace a failed producer, a selected input or an older finding.
    let version_change = bound_range
        .filter(|_| {
            health_ok
                && health["freshness"]["verdict"] == "FRESH"
                && config["selectionMode"] == "globs-v1"
                && launchers::PATHS.iter().all(|path| {
                    expected_paths.contains(*path)
                        && !candidates.iter().any(|entry| entry["path"] == *path)
                        && !live_candidates
                            .iter()
                            .any(|entry| entry["relPath"] == *path)
                })
        })
        .and_then(|source| launchers::prove(root, source, parsed));
    if let Some(change) = &version_change {
        let locations: Vec<_> = launchers::PATHS
            .iter()
            .map(|path| json!({"file":path}))
            .collect();
        append_finding(
            report,
            json!({
                "rule":"analysis_scope_incomplete", "tier":"advisory", "severity":"warn",
                "message":format!("Verified only the generated launcher version change {change} against both pinned templates. JavaScript behavior remains unverified."),
                "locations":locations, "nodeIds":[]
            }),
        );
        append_unknown(report, "Generated launcher byte parity does not establish JavaScript coverage or host execution.".to_owned());
    }

    let mut blocking_paths = BTreeSet::new();
    let mut partial_negative_paths = BTreeSet::new();
    for path in expected_paths {
        let Some(candidate) = candidates.iter().find(|entry| entry["path"] == path) else {
            if health_ok
                && let Some(coverage) = removed.covered_preimage(&path, candidates, decisions)
                && !live_candidates.iter().any(|entry| entry["relPath"] == path)
            {
                if coverage.requires_partial_negative_warning() {
                    partial_negative_paths.insert(path);
                }
                continue;
            }
            let launcher = launchers::PATHS.contains(&path.as_str());
            let live_excluded =
                health_ok && !launcher && live_excludes_path(&live_candidates, &path);
            let verified_launcher = version_change.is_some() && launcher;
            if !live_excluded && !verified_launcher {
                blocking_paths.insert(path);
            }
            continue;
        };
        if candidate["selectionDecision"] == "excluded" {
            continue;
        }
        let identity = candidate["candidateIdentity"].as_str();
        let gate_failed = candidate_has_load_bearing_gate_failure(candidate, decisions);
        if !health_ok || candidate["analysisOutcome"] != "analyzed" || gate_failed {
            blocking_paths.insert(path);
        } else if candidate["negativeEvidenceEligible"] == false
            || decisions.is_some_and(|all| {
                all.iter()
                    .filter(|d| identity.is_some_and(|id| d["candidateIdentity"] == id))
                    .any(|d| d["gates"]["negativeCompleteness"] == "failed")
            })
        {
            partial_negative_paths.insert(path);
        }
    }
    let workspace = (config["selectionMode"] == "globs-v1").then_some(&health["workspace"]);
    push_preflight_findings(report, blocking_paths, partial_negative_paths, workspace);
    Ok(())
}

fn collect_scope_paths(parsed: &ParsedDiffChanges) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    for path in &parsed.scope_paths {
        paths.insert(path.clone());
    }
    for file in &parsed.files {
        if let Some(old) = &file.old_path {
            paths.insert(old.clone());
        }
    }
    paths
}

// Discovery uses relPath. Only the health projection names this field path.
// An exclusion cannot be inferred from absence or from an ambiguous row.
fn live_excludes_path(candidates: &[Value], path: &str) -> bool {
    let mut matching = candidates.iter().filter(|row| row["relPath"] == path);
    let Some(row) = matching.next() else {
        return false;
    };
    matching.next().is_none()
        && row.get("path").is_none()
        && row["selectionDecision"] == "excluded"
        && row["analysisOutcome"] == "not_applicable"
        && matches!(
            row["reason"].as_str(),
            Some("EXCLUDE_MATCH" | "INCLUDE_MISS")
        )
}

fn discover_live_candidates(root: &Path, config: &Value) -> Result<Vec<Value>, Failure> {
    let mut live_config = config.clone();
    live_config["repositoryRoot"] = json!(root);
    let request = json!({
        "schemaVersion": 1,
        "operation": "capture",
        "config": live_config,
        "workers": 1,
    });
    let captured = backend::capture(&request).map_err(|error| coded("ANALYSIS_FAILED", error))?;
    Ok(captured.request["discovery"]["candidates"]
        .as_array()
        .cloned()
        .unwrap_or_default())
}

fn candidate_has_load_bearing_gate_failure(candidate: &Value, decisions: Option<&[Value]>) -> bool {
    let identity = candidate["candidateIdentity"].as_str();
    decisions.is_none_or(|all| {
        let mut matching = all
            .iter()
            .filter(|d| identity.is_some_and(|id| d["candidateIdentity"] == id));
        let Some(first) = matching.next() else {
            return true;
        };
        std::iter::once(first)
            .chain(matching)
            .any(has_load_bearing_gate_failure)
    })
}

fn has_load_bearing_gate_failure(decision: &Value) -> bool {
    decision["decisionKind"] == "pre_subject"
        || [
            "discoveryAndScope",
            "bindingAndIntegrity",
            "currentFreshness",
            "capabilityMatch",
            "taskRelativeAuthority",
        ]
        .into_iter()
        .any(|gate| decision["gates"][gate] == "failed")
}

fn push_preflight_findings(
    report: &mut Value,
    blocking_paths: BTreeSet<String>,
    partial_negative_paths: BTreeSet<String>,
    workspace: Option<&Value>,
) {
    if !blocking_paths.is_empty() {
        let paths: Vec<String> = blocking_paths.into_iter().collect();
        let mut message = format!(
            "Analysis scope incomplete for changed path(s): {}",
            paths.join(", ")
        );
        let mut roots = BTreeSet::new();
        let mut manifests = BTreeSet::new();
        for issue in workspace
            .and_then(|w| w["diagnostics"].as_array())
            .into_iter()
            .flatten()
        {
            let Some(directories) = issue["roots"].as_array() else {
                continue;
            };
            if issue["code"] == "AMBIGUOUS_LAYOUT"
                && directories.iter().filter_map(Value::as_str).any(|root| {
                    root == "."
                        || paths.iter().any(|p| {
                            p == root || p.strip_prefix(root).is_some_and(|s| s.starts_with('/'))
                        })
                })
            {
                roots.extend(directories.iter().filter_map(Value::as_str));
                manifests.extend(
                    issue["evidence"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|item| item["manifestPath"].as_str()),
                );
            }
        }
        if !roots.is_empty() {
            let names = roots
                .into_iter()
                .map(|root| {
                    if root == "." {
                        "the repository root"
                    } else {
                        root
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let files = if manifests.is_empty() {
                "the affected manifests".to_owned()
            } else {
                manifests.into_iter().collect::<Vec<_>>().join(", ")
            };
            message.push_str(&format!(
                ". AMBIGUOUS_LAYOUT in {names}. Check {files} for unique package names and direct or one-level workspace patterns, then run semctx index."
            ));
        }
        let locations: Vec<Value> = paths.iter().map(|path| json!({"file": path})).collect();
        append_finding(
            report,
            json!({
                "rule": "analysis_scope_incomplete",
                "tier": "strict",
                "severity": "block",
                "message": message,
                "nodeIds": [],
                "locations": locations,
            }),
        );
    }
    if !partial_negative_paths.is_empty() {
        let paths: Vec<String> = partial_negative_paths.into_iter().collect();
        let locations: Vec<Value> = paths.iter().map(|path| json!({"file": path})).collect();
        append_finding(
            report,
            json!({
                "rule": "analysis_scope_incomplete",
                "tier": "advisory",
                "severity": "warn",
                "message": format!("Negative completeness missing for changed path(s): {}", paths.join(", ")),
                "nodeIds": [],
                "locations": locations,
            }),
        );
    }
}

fn append_unknown(report: &mut Value, message: String) {
    if let Some(unknowns) = report["unknowns"].as_array_mut() {
        let item = Value::String(message);
        if !unknowns.contains(&item) {
            unknowns.push(item);
        }
    }
}

fn prepend_finding(report: &mut Value, finding: Value) {
    if let Some(findings) = report["findings"].as_array_mut() {
        findings.insert(0, finding);
    }
}

fn append_finding(report: &mut Value, finding: Value) {
    if let Some(findings) = report["findings"].as_array_mut() {
        findings.push(finding);
    }
}

fn recompute_summary_and_verdict(report: &mut Value) {
    let mut blocks = 0u64;
    let mut warns = 0u64;
    if let Some(findings) = report["findings"].as_array() {
        for finding in findings {
            match finding["severity"].as_str() {
                Some("block") => blocks += 1,
                Some("warn") => warns += 1,
                _ => {}
            }
        }
    }
    let verdict = if blocks > 0 {
        "BLOCK"
    } else if warns > 0 {
        "WARN"
    } else {
        "PASS"
    };
    report["verdict"] = json!(verdict);
    report["summary"] = json!({
        "blockCount": blocks,
        "warnCount": warns,
    });
}

fn render_cli_outcome(
    root: &Path,
    outcome: &VerificationOutcome,
    format: Format,
    fail_on: &str,
    output_path: Option<&Path>,
    recorded_line: Option<&str>,
) -> i32 {
    if let Some(requested) = output_path
        && let Err(error) = write_output_file(root, requested, &outcome.report)
    {
        return emit_error(&error);
    }
    let verdict = outcome.report["verdict"].as_str().unwrap_or("BLOCK");
    let rendered = match format {
        Format::Json => serde_json::to_string_pretty(&outcome.report)
            .ok()
            .map(|s| (s, None)),
        Format::Github => render_github_source(&outcome.report, &outcome.source_label)
            .map(|stdout| (stdout, None)),
        Format::Text => render_text_source(
            &outcome.report,
            outcome.impacted_nodes,
            index_read::color_enabled(),
            &outcome.source_label,
        ),
    };
    let Some((stdout, stderr)) = rendered else {
        return emit_error(&coded("INTERNAL_ERROR", "failed to render verify report"));
    };
    println!("{stdout}");
    if let Some(line) = recorded_line {
        println!("{line}");
    }
    if let Some(stderr) = stderr {
        eprintln!("{stderr}");
    }
    verification_exit(verdict, fail_on)
}

fn write_output_file(root: &Path, requested: &Path, report: &Value) -> Result<(), Failure> {
    let canonical_root = canonical_repository_path(root)?;
    let destination = validate_output_path(&canonical_root, requested)?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| coded("IO_ERROR", error))?;
    }
    let bytes = serde_json::to_vec_pretty(report)?;
    report_output::replace(&canonical_root, &destination, &bytes).map_err(|error| match error {
        report_output::OutputError::Linked(path) => coded(
            "INVALID_TASK_INPUT",
            format!("refusing symbolic link in output path: {}", path.display()),
        ),
        report_output::OutputError::Io(io_err) => coded("IO_ERROR", io_err),
    })
}

fn resolve_existing_prefix(path: &Path) -> Result<PathBuf, Failure> {
    let normalized = normalize_path(path)?;
    let mut missing = Vec::new();
    let mut cursor = normalized.as_path();
    while !cursor.exists() {
        let Some(name) = cursor.file_name() else {
            return Ok(normalized);
        };
        missing.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            return Ok(normalized);
        };
        cursor = parent;
    }
    let mut resolved = canonical_repository_path(cursor).map_err(|_| {
        coded(
            "INVALID_TASK_INPUT",
            "--output must resolve inside the repository root",
        )
    })?;
    for component in missing.into_iter().rev() {
        resolved.push(component);
    }
    Ok(resolved)
}

fn validate_output_path(root: &Path, requested: &Path) -> Result<PathBuf, Failure> {
    if requested.as_os_str().is_empty() {
        return Err(coded("INVALID_TASK_INPUT", "invalid --output path"));
    }
    let abs = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        root.join(requested)
    };
    let clean = resolve_existing_prefix(&abs)?;
    if !clean.starts_with(root) || clean == root {
        return Err(coded(
            "INVALID_TASK_INPUT",
            "--output must resolve inside the repository root",
        ));
    }
    let rel = clean
        .strip_prefix(root)
        .map_err(|_| coded("INVALID_TASK_INPUT", "invalid relative --output path"))?;
    let mut parts = rel.components().filter_map(|c| match c {
        Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
        _ => None,
    });
    match (parts.next().as_deref(), parts.next().as_deref()) {
        (Some(".git"), _) => {
            return Err(coded(
                "INVALID_TASK_INPUT",
                "--output cannot write inside .git",
            ));
        }
        (Some(".semctx"), Some("reports")) => {}
        (Some(".semctx"), _) => {
            return Err(coded(
                "INVALID_TASK_INPUT",
                "--output cannot overwrite reserved .semctx workspace files",
            ));
        }
        _ => {}
    }
    let mut probe = root.to_path_buf();
    for component in rel.components() {
        probe.push(component);
        if let Ok(meta) = fs::symlink_metadata(&probe)
            && meta.file_type().is_symlink()
        {
            return Err(coded(
                "INVALID_TASK_INPUT",
                "--output cannot traverse or target a symbolic link",
            ));
        }
    }
    Ok(clean)
}

fn normalize_path(path: &Path) -> Result<PathBuf, Failure> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(coded("INVALID_TASK_INPUT", "invalid parent path component"));
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    Ok(out)
}

fn map_readiness_error(error: ReadinessError, detailed_store_errors: bool) -> Failure {
    match error {
        ReadinessError::ConfigNotFound => {
            coded("CONFIG_NOT_FOUND", "Semctx configuration was not found")
        }
        ReadinessError::RepoNotIndexed => coded("REPO_NOT_INDEXED", "Repository is not indexed"),
        ReadinessError::ConfigInvalid => coded("CONFIG_INVALID", "Semctx configuration is invalid"),
        other if detailed_store_errors => coded("STORE_ERROR", format!("{other:?}")),
        _ => coded("STORE_ERROR", "Repository state is unavailable"),
    }
}

fn error_code(error: &Failure) -> &'static str {
    error
        .downcast_ref::<super::CodedFailure>()
        .map_or("INTERNAL_ERROR", |coded| coded.code)
}

fn emit_error(error: &Failure) -> i32 {
    let code = error_code(error);
    eprintln!("ERROR [{code}] {error}");
    if code == "CONTROL_INPUTS_UNSAFE" {
        3
    } else {
        1
    }
}

#[cfg(test)]
mod live_exclusion_tests {
    use super::*;

    #[test]
    fn only_a_unique_live_exclusion_can_explain_a_missing_path() {
        let path = "src/later.py";
        let excluded = json!({
            "relPath": path, "language": "python", "selectionDecision": "excluded",
            "analysisOutcome": "not_applicable", "reason": "EXCLUDE_MATCH"
        });
        let outside = json!({
            "relPath": "docs/notes.txt", "language": "unknown", "selectionDecision": "excluded",
            "analysisOutcome": "not_applicable", "reason": "INCLUDE_MISS"
        });
        let live = [excluded.clone(), outside];
        assert!(
            live_excludes_path(&live, path),
            "explicit relPath exclusion lost"
        );
        assert!(live_excludes_path(&live, "docs/notes.txt"));
        assert!(!live_excludes_path(&live, "src/other.py"));
        assert!(!live_excludes_path(&[], path));

        let selected = json!({
            "relPath": path, "language": "python", "selectionDecision": "selected",
            "reason": "SELECTED"
        });
        assert!(!live_excludes_path(std::slice::from_ref(&selected), path));
        assert!(!live_excludes_path(
            &[excluded.clone(), selected.clone()],
            path
        ));
        assert!(!live_excludes_path(&[selected, excluded.clone()], path));
        assert!(!live_excludes_path(
            &[excluded.clone(), excluded.clone()],
            path
        ));

        let mut projected = excluded.clone();
        projected["path"] = json!(path);
        assert!(!live_excludes_path(std::slice::from_ref(&projected), path));
        projected.as_object_mut().unwrap().remove("relPath");
        assert!(!live_excludes_path(&[projected], path));
        for (field, value) in [
            ("selectionDecision", "selected"),
            ("analysisOutcome", "failed"),
            ("reason", "IGNORED_GENERATED_OUTPUT"),
        ] {
            let mut row = excluded.clone();
            row[field] = json!(value);
            assert!(!live_excludes_path(&[row], path));
        }
    }

    #[test]
    fn ambiguous_layout_guidance_names_roots_and_manifests_in_shipping_builds() {
        let diff = "diff --git a/packages/alpha/src/value.ts b/packages/alpha/src/value.ts\n\
--- a/packages/alpha/src/value.ts\n\
+++ b/packages/alpha/src/value.ts\n\
@@ -1 +1 @@\n\
-export const value = 1;\n\
+export const value = 2;\n";
        let parsed = parse_unified_diff_changes(diff.as_bytes()).unwrap();
        let observation = health::Observation::for_test(json!({
            "binding": {"status": "valid"},
            "freshness": {"verdict": "FRESH", "canRunHighRiskControl": true},
            "candidates": [{
                "candidateIdentity": "typescript:packages/alpha/src/value.ts",
                "path": "packages/alpha/src/value.ts",
                "selectionDecision": "selected",
                "analysisOutcome": "analyzed",
                "negativeEvidenceEligible": true
            }],
            "evaluations": {
                "decisions": [{
                    "candidateIdentity": "typescript:packages/alpha/src/value.ts",
                    "decisionKind": "pre_subject",
                    "gates": {
                        "discoveryAndScope": "failed",
                        "bindingAndIntegrity": "not_applicable",
                        "currentFreshness": "not_applicable",
                        "capabilityMatch": "not_applicable",
                        "taskRelativeAuthority": "not_applicable",
                        "negativeCompleteness": "not_applicable"
                    }
                }]
            },
            "workspace": {
                "diagnostics": [{
                    "code": "AMBIGUOUS_LAYOUT",
                    "roots": ["packages/alpha", "packages/beta"],
                    "message": "Workspace identity '@scope/alpha' is ambiguous.",
                    "evidence": [
                        {"manifestPath": "packages/alpha/package.json", "field": "name", "value": "@scope/alpha"},
                        {"manifestPath": "packages/beta/package.json", "field": "name", "value": "@scope/alpha"}
                    ]
                }]
            }
        }));
        let globs_config = json!({"version": 2, "selectionMode": "globs-v1"});
        let mut report = json!({"findings": [], "unknowns": []});
        apply_health_preflight(
            &mut report,
            Path::new("."),
            &globs_config,
            &observation,
            &parsed,
            None,
            #[cfg(feature = "native-analysis-preview")]
            &history::RemovedPaths::default(),
        )
        .unwrap();
        let message = report["findings"][0]["message"].as_str().unwrap();
        for expected in [
            "packages/alpha/src/value.ts",
            "AMBIGUOUS_LAYOUT",
            "packages/alpha, packages/beta",
            "packages/alpha/package.json, packages/beta/package.json",
            "semctx index",
        ] {
            assert!(
                message.contains(expected),
                "{expected} missing in {message}"
            );
        }

        let legacy_config = json!({"version": 1});
        let mut legacy_report = json!({"findings": [], "unknowns": []});
        apply_health_preflight(
            &mut legacy_report,
            Path::new("."),
            &legacy_config,
            &observation,
            &parsed,
            None,
            #[cfg(feature = "native-analysis-preview")]
            &history::RemovedPaths::default(),
        )
        .unwrap();
        let legacy_message = legacy_report["findings"][0]["message"].as_str().unwrap();
        assert!(legacy_message.contains("packages/alpha/src/value.ts"));
        assert!(!legacy_message.contains("AMBIGUOUS_LAYOUT"));
    }
}
