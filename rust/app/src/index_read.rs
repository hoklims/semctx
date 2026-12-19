#[cfg(any(
    all(
        any(target_os = "linux", target_os = "macos"),
        feature = "unix-mcp-target-propose-proof"
    ),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-target-propose-proof"
    )
))]
pub(crate) mod target_sql;

pub(crate) mod baseline;
pub(crate) mod health;
#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
pub(crate) mod python;
pub(crate) mod sql_stale;
pub(crate) mod terminal;

#[cfg(all(unix, feature = "native-only"))]
pub(crate) mod excluded_python;
#[cfg(all(unix, feature = "native-only"))]
pub(crate) mod sql_v2;
#[cfg(all(
    windows,
    any(
        feature = "windows-mcp-transition-authorization-proof",
        feature = "windows-mcp-deletion-authorization-proof"
    )
))]
mod windows_control_attestation;
#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "sql-v2-windows-ordinary-first-record-preview"
))]
mod windows_sql_v2;

use std::ffi::OsString;
use std::path::Path;

use semctx_canonical::canonical_json;
use semctx_cli_args::parse_args;
use semctx_index_health_projection::project_index_health_data;
use serde_json::{Value, json};

#[cfg(all(
    feature = "python-index-workspace-first-probe",
    any(
        unix,
        all(
            windows,
            feature = "native-only",
            feature = "python-index-windows-first-record-proof"
        )
    )
))]
#[allow(unused_imports)]
pub(crate) use baseline::RecordedPythonWorkspace;
pub(crate) use baseline::{
    Failure, assess_checkpointed_index, authored_query_status, optional_baseline, read_index,
    status_report,
};
#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
pub(crate) use health::ordinary_rust_index_health;
#[cfg(all(unix, feature = "rust-index-preview"))]
#[allow(unused_imports)]
pub(crate) use health::rust_index_health;
#[allow(unused_imports)]
pub(crate) use health::{HealthProducer, index_health, index_health_projection};
#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
#[allow(unused_imports)]
pub(crate) use python::{PythonIndexObservation, observe_python_index};
#[cfg(all(
    feature = "python-index-workspace-first-probe",
    any(
        unix,
        all(
            windows,
            feature = "native-only",
            feature = "python-index-windows-first-record-proof"
        )
    )
))]
#[allow(unused_imports)]
pub(crate) use python::{
    PythonWorkspaceRecordTime, observe_clean_python_workspace, observe_clean_python_workspace_with,
    observe_current_recorded_python_workspace_index, observe_python_workspace_index,
};
#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
#[allow(unused_imports)]
pub(crate) use python::{
    mcp_python_workspace, mcp_python_workspace_health, observe_linked_python_workspace,
    observe_ordinary_python_workspace_index, observe_profiled_python_workspace_generation,
    observe_python_workspace_index_with_docs_links,
};
#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
#[allow(unused_imports)]
pub(crate) use python::{
    observe_held_clean_windows_python_workspace, observe_windows_python_workspace_for_verification,
    observe_with_held_windows_python_database,
};
#[cfg(all(unix, feature = "python-index-first-record-preview"))]
#[allow(unused_imports)]
pub(crate) use python::{
    observe_python_recovery_replacements, observe_python_verification_replacements,
    rebuilt_python_replacement_health,
};
#[cfg(all(
    windows,
    feature = "native-only",
    feature = "python-index-windows-first-record-proof"
))]
#[allow(unused_imports)]
pub(crate) use python::{
    observe_windows_python_transition, observe_windows_recorded_python_replacement,
};
#[cfg(any(
    all(
        unix,
        any(
            feature = "unix-mcp-transition-authorization-proof",
            feature = "unix-mcp-deletion-authorization-proof"
        )
    ),
    all(
        windows,
        any(
            feature = "windows-mcp-transition-authorization-proof",
            feature = "windows-mcp-deletion-authorization-proof"
        )
    )
))]
pub(crate) use sql_stale::ControlAttestationSqlObservation;
#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) use sql_stale::doctor_staged_sql_health;
#[cfg(all(
    unix,
    any(
        feature = "unix-mcp-transition-authorization-proof",
        feature = "unix-mcp-deletion-authorization-proof"
    )
))]
pub(crate) use sql_stale::observe_control_attestation_sql;
#[cfg(feature = "native-only")]
pub(crate) use sql_stale::setup_sql_health;
pub(crate) use sql_stale::{read_stale_sql_index, sealed_dirty_sql_graph_inputs};
pub(crate) use terminal::{
    health_exit_code, render_health_text, render_status, render_status_text, status_warning,
};
#[cfg(all(
    windows,
    any(
        feature = "windows-mcp-transition-authorization-proof",
        feature = "windows-mcp-deletion-authorization-proof"
    )
))]
pub(crate) use windows_control_attestation::observe_control_attestation_sql;

#[allow(unused_imports)]
pub(crate) use crate::index_v2_shared::{
    CLEAN_WORKING_DIFF, REMEDY, STALE_BASELINE_UNKNOWN, canonical_recorded_time, color_enabled,
    paint, stale_baseline_status, tool_version,
};

pub(crate) fn run(args: &[OsString]) -> Option<(String, Option<String>, i32)> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let [command @ ("status" | "index-health")] = args.positionals() else {
        return None;
    };
    let as_json = args.flag_bool("json");
    if !args.duplicate_flags().is_empty() {
        return None;
    }
    let flags = args.flags();
    let has = |name| flags.iter().any(|(key, _)| *key == name);
    if flags.iter().any(|(flag, _)| match *flag {
        "json" | "root" => false,
        "sql-v2-first-record-preview" => !cfg!(all(unix, feature = "native-only")),
        "python-index-preview" => !cfg!(all(
            windows,
            feature = "native-only",
            feature = "python-index-windows-first-record-proof"
        )),
        "python-workspace-preview" => !cfg!(all(
            feature = "python-index-workspace-first-probe",
            any(
                unix,
                all(
                    windows,
                    feature = "native-only",
                    feature = "python-index-windows-first-record-proof"
                )
            )
        )),
        "summary" | "section" | "cursor" | "limit" => *command != "index-health",
        _ => true,
    }) {
        return None;
    }
    let root = Path::new(if has("root") {
        args.flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))?
    } else {
        "."
    });
    let mut request = json!({});
    let project = has("summary") || has("section");
    if project && !as_json {
        return None;
    }
    if has("summary") && (!args.flag_bool("summary") || has("section")) {
        return None;
    }
    if has("section") {
        request["section"] = json!(args.flag_string("section")?);
    }
    if has("cursor") {
        request["cursor"] = json!(
            args.flag_string("cursor")
                .filter(|cursor| !cursor.is_empty())?
        );
    }
    if has("limit") {
        let limit = args
            .flag_string("limit")
            .filter(|limit| !limit.is_empty() && limit.bytes().all(|byte| byte.is_ascii_digit()))?
            .parse::<u64>()
            .ok()?;
        request["limit"] = json!(limit);
    }
    if !has("section") && (has("cursor") || has("limit")) {
        return None;
    }
    let version = tool_version()?;
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "sql-v2-windows-ordinary-first-record-preview"
    ))]
    if *command == "status"
        && as_json
        && flags.iter().all(|(name, value)| match *name {
            "json" => *value == semctx_cli_args::FlagValue::Present,
            "root" => true,
            _ => false,
        })
    {
        match windows_sql_v2::assess(root, &version) {
            Ok(Some(output)) => return Some(output),
            Ok(None) => (),
            Err(_) => return None,
        }
    }

    #[cfg(all(unix, feature = "native-only"))]
    {
        let explicit = has("sql-v2-first-record-preview");
        let ordinary = cfg!(feature = "sql-v2-ordinary-record-preview")
            && flags
                .iter()
                .all(|(name, _)| matches!(*name, "json" | "root"));
        if explicit
            && (!as_json
                || !args.flag_bool("sql-v2-first-record-preview")
                || flags.iter().any(|(name, _)| {
                    !matches!(*name, "json" | "root" | "sql-v2-first-record-preview")
                }))
        {
            return None;
        }
        if explicit || ordinary {
            let assessment = sql_v2::assess(root, &version);
            #[cfg(feature = "sql-v2-ordinary-record-preview")]
            let assessment = assessment.or_else(|error| {
                if ordinary && !explicit {
                    sql_v2::assess_rebuilt(root, &version)
                } else {
                    Err(error)
                }
            });
            match assessment {
                Ok(sql_v2::Assessment { status, plane, .. }) => {
                    if *command == "status" {
                        return render_status(&status, as_json);
                    }
                    let health = index_health(&status, &plane).ok()?;
                    let exit = health_exit_code(&health)?;
                    let output = if as_json {
                        serde_json::to_string_pretty(&health).ok()?
                    } else {
                        render_health_text(&health, color_enabled())?
                    };
                    return Some((output, None, exit));
                }
                Err(_) if explicit => return None,
                Err(_) => {}
            }
        }
    }
    #[cfg(all(
        windows,
        feature = "native-only",
        feature = "python-index-windows-first-record-proof"
    ))]
    let python_assessment = if has("python-index-preview") {
        if !args.flag_bool("python-index-preview")
            || !as_json
            || flags
                .iter()
                .any(|(name, _)| !matches!(*name, "json" | "root" | "python-index-preview"))
        {
            return None;
        }
        let anchor = if has("root") {
            semctx_index_write::FirstIndexWorkspace::from_root(root)
        } else {
            semctx_index_write::FirstIndexWorkspace::from_current_dir()
        }
        .ok()?;
        let config = semctx_python_extract::python_index_config(anchor.root_path()).ok()?;
        if !super::index_python::strict_config(&config) {
            return None;
        }
        let observation =
            python::observe_windows_recorded_python_replacement(&anchor, &version).ok()?;
        Some((observation.status, observation.plane))
    } else {
        None
    };
    #[cfg(not(all(
        windows,
        feature = "native-only",
        feature = "python-index-windows-first-record-proof"
    )))]
    let python_assessment: Option<(Value, Value)> = None;
    #[cfg(all(
        feature = "python-index-workspace-first-probe",
        any(
            unix,
            all(
                windows,
                feature = "native-only",
                feature = "python-index-windows-first-record-proof"
            )
        )
    ))]
    let python_assessment = if has("python-workspace-preview") {
        if !args.flag_bool("python-workspace-preview")
            || !as_json
            || flags
                .iter()
                .any(|(name, _)| !matches!(*name, "json" | "root" | "python-workspace-preview"))
        {
            return None;
        }
        let anchor = if has("root") {
            semctx_index_write::FirstIndexWorkspace::from_root(root)
        } else {
            semctx_index_write::FirstIndexWorkspace::from_current_dir()
        };
        let Some(observed) = anchor.ok().and_then(|anchor| {
            python::observe_current_recorded_python_workspace_index(&anchor, &version).ok()
        }) else {
            return Some((
                String::new(),
                Some(
                    "[PYTHON_INDEX_PREVIEW_REFUSED] expected a clean, recorded Python workspace"
                        .to_owned(),
                ),
                1,
            ));
        };
        Some((observed.status, observed.plane))
    } else {
        python_assessment
    };
    #[cfg(any(
        all(unix, feature = "python-workspace-unflagged-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-workspace-unflagged-preview"
        )
    ))]
    let profiled_workspace = flags
        .iter()
        .all(|(name, value)| {
            *name == "root" || *name == "json" && *value == semctx_cli_args::FlagValue::Present
        })
        .then(|| {
            #[cfg(unix)]
            return semctx_python_extract::with_workspace_extraction_reuse(|| {
                python::observe_ordinary_python_workspace_index(root, &version).ok()
            });
            #[cfg(windows)]
            return crate::index_python::profiled_workspace_anchor(root).and_then(|anchor| {
                python::observe_windows_profiled_python_workspace_index(&anchor, &version).ok()
            });
        })
        .flatten();
    #[cfg(any(
        all(unix, feature = "python-workspace-unflagged-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-workspace-unflagged-preview"
        )
    ))]
    let workspace_profile_matched = profiled_workspace.is_some();
    #[cfg(any(
        all(unix, feature = "python-workspace-unflagged-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-workspace-unflagged-preview"
        )
    ))]
    let python_assessment = python_assessment
        .or_else(|| profiled_workspace.map(|observation| (observation.status, observation.plane)));
    #[cfg(all(unix, feature = "native-only"))]
    let excluded_python = || {
        if !as_json
            || flags
                .iter()
                .any(|(name, _)| !matches!(*name, "json" | "root"))
        {
            return Err("excluded Python edit requires plain JSON output".into());
        }
        excluded_python::assess(root, &version)
            .map(|observation| (observation.status, observation.plane))
    };
    #[cfg(any(
        all(unix, feature = "sql-python-first-record-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-markdown-read-proof"
        )
    ))]
    let mixed = || {
        if flags
            .iter()
            .any(|(name, _)| !matches!(*name, "json" | "root"))
        {
            return Err("unsupported mixed index read arguments".into());
        }
        crate::index_record::mixed::assess_index_read(root, &version)
            .map(|observation| (observation.status, observation.plane))
    };
    #[cfg(all(
        feature = "native-only",
        any(unix, windows),
        not(any(
            feature = "python-index-preview",
            feature = "sql-python-first-record-preview",
            feature = "windows-python-markdown-read-proof"
        ))
    ))]
    if python_assessment.is_none() && crate::index_repository::is_v2_config(root) {
        return None;
    }
    if *command == "index-health" {
        let assessment = python_assessment.or_else(|| {
            let observed =
                assess_index(root, &version).or_else(|_| assess_markdown_relations(root, &version));
            #[cfg(all(unix, feature = "native-only"))]
            let observed = observed.or_else(|_| excluded_python());
            observed.ok()
        });
        #[cfg(all(
            feature = "python-index-workspace-first-probe",
            any(
                unix,
                all(
                    windows,
                    feature = "native-only",
                    feature = "python-index-windows-first-record-proof"
                )
            )
        ))]
        let producer = {
            #[cfg(not(any(
                all(unix, feature = "python-workspace-unflagged-preview"),
                all(
                    windows,
                    target_arch = "x86_64",
                    feature = "windows-python-workspace-unflagged-preview"
                )
            )))]
            let workspace_profile_matched = false;
            if has("python-workspace-preview") || workspace_profile_matched {
                HealthProducer::PythonWorkspace
            } else {
                HealthProducer::Standard
            }
        };
        #[cfg(not(all(
            feature = "python-index-workspace-first-probe",
            any(
                unix,
                all(
                    windows,
                    feature = "native-only",
                    feature = "python-index-windows-first-record-proof"
                )
            )
        )))]
        let producer = HealthProducer::Standard;
        #[cfg(not(any(
            all(unix, feature = "sql-python-first-record-preview"),
            all(
                windows,
                target_arch = "x86_64",
                feature = "windows-python-markdown-read-proof"
            )
        )))]
        let (status, plane) = assessment?;
        #[cfg(any(
            all(unix, feature = "sql-python-first-record-preview"),
            all(
                windows,
                target_arch = "x86_64",
                feature = "windows-python-markdown-read-proof"
            )
        ))]
        let (status, plane, producer) = match assessment {
            Some((status, plane)) => (status, plane, producer),
            None => {
                let (status, plane) = mixed().ok()?;
                (status, plane, HealthProducer::MixedPython)
            }
        };
        let health = index_health_projection(&status, &plane, producer).ok()?;
        let exit = health_exit_code(&health)?;
        let rendered = if project {
            let projected = project_index_health_data(health, request).ok()?;
            canonical_json(projected.get("report")?).ok()?
        } else if as_json {
            serde_json::to_string_pretty(&health).ok()?
        } else {
            render_health_text(&health, color_enabled())?
        };
        return Some((rendered, None, exit));
    }
    let status = python_assessment.map(|(status, _)| status).or_else(|| {
        let observed = status_at(root, &version)
            .or_else(|_| assess_markdown_relations(root, &version).map(|(status, _)| status));
        #[cfg(all(unix, feature = "native-only"))]
        let observed = observed.or_else(|_| excluded_python().map(|(status, _)| status));
        #[cfg(any(
            all(unix, feature = "sql-python-first-record-preview"),
            all(
                windows,
                target_arch = "x86_64",
                feature = "windows-python-markdown-read-proof"
            )
        ))]
        let observed = observed.or_else(|_| mixed().map(|(status, _)| status));
        observed.ok()
    })?;
    render_status(&status, as_json)
}

pub(crate) fn mcp_status(root: &Path) -> Option<Value> {
    #[cfg(all(
        feature = "native-only",
        any(unix, windows),
        not(any(
            feature = "python-index-preview",
            feature = "sql-python-first-record-preview",
            feature = "windows-python-markdown-read-proof"
        ))
    ))]
    if crate::index_repository::is_v2_config(root) {
        return None;
    }
    status_at(root, &tool_version()?).ok()
}

pub(crate) fn mcp_index_health(root: &Path) -> Option<Value> {
    #[cfg(all(
        feature = "native-only",
        any(unix, windows),
        not(any(
            feature = "python-index-preview",
            feature = "sql-python-first-record-preview",
            feature = "windows-python-markdown-read-proof"
        ))
    ))]
    if crate::index_repository::is_v2_config(root) {
        return None;
    }
    let (status, plane) = assess_index(root, &tool_version()?).ok()?;
    index_health(&status, &plane).ok()
}

fn status_at(root: &Path, tool_version: &str) -> Result<Value, Failure> {
    assess_index(root, tool_version)
        .map(|result| result.0)
        .or_else(|_| sql_stale::observe_stale_status(root, tool_version))
}

fn assess_index(root: &Path, version: &str) -> Result<(Value, Value), Failure> {
    let assessment = sql_stale::assess_sql(root, version).map(|sql| (sql.status, sql.plane));
    #[cfg(feature = "native-only")]
    let assessment = assessment.or_else(|_| sql_stale::assess_setup_sql(root, version));
    #[cfg(all(any(unix, windows), feature = "python-index-preview"))]
    let assessment = assessment.or_else(|_| python::assess_python(root, version));
    assessment
}

pub(crate) fn assess_markdown_relations(
    root: &Path,
    tool_version: &str,
) -> Result<(Value, Value), Failure> {
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if crate::index_repository::is_v2_config(root) {
        return Err("legacy Markdown fast-path requires config version 1".into());
    }
    if semctx_sql_index::legacy_sql_excluded_by_typescript(root) {
        return Err("legacy Markdown fast-path excluded by TypeScript sources".into());
    }
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let verified = semctx_verification_state_native::capture_clean_git_state(&root)?;
    let baseline = optional_baseline(&root)?;
    let observed = semctx_sql_index::capture(&root)?;
    let (snapshot, indexed) = read_index(&root)?;
    let expected = semctx_sql_index::prepare_clean_markdown_relations(
        &root,
        &observed,
        &indexed.captured_at,
        tool_version,
    )?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, &expected, &verified)?;
    if let Some(baseline) = &baseline {
        let analyzed = semctx_verification_state_native::capture_recordable_git_observation(&root)?;
        if analyzed.0 != verified || seal != expected.seal {
            return Err("unsupported Markdown relation baseline".into());
        }
        crate::index_record::graph_predicates::validate_markdown_record_baseline(
            &root, &analyzed, &observed, &expected, baseline,
        )?;
    }
    let status = status_report(seal.clone())?;
    if (seal != expected.seal && status["reasons"] != json!(["HEAD_MISMATCH"]))
        || semctx_verification_state_native::capture_clean_git_state(&root)? != verified
        || semctx_sql_index::capture(&root)? != observed
    {
        return Err("Markdown relation generation is not bound to the current source".into());
    }
    semctx_sql_index::revalidate_markdown_relation_inputs(&root, &observed, &expected)?;
    if optional_baseline(&root)? != baseline {
        return Err("Markdown relation baseline changed during capture".into());
    }
    let (snapshot, indexed) = read_index(&root)?;
    let (final_seal, final_plane) =
        assess_checkpointed_index(snapshot, indexed, &expected, &verified)?;
    if final_seal != seal || final_plane != plane {
        return Err("Markdown relation generation changed during capture".into());
    }
    Ok((status, plane))
}
