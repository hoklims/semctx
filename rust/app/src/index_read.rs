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

use semctx_canonical::{canonical_json, digest_canonical};
use semctx_cli_args::parse_args;
use semctx_index_health_projection::project_index_health_data;
use semctx_index_publication::{
    IndexedInputs, ObservedInputs, SealInput, assemble_seal, observe_empty_model,
};
use semctx_index_snapshot::{
    IndexHealthSnapshot, decode_index_facts, decode_markdown_relation_facts,
    read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::Path;

pub(crate) const CLEAN_WORKING_DIFF: &str =
    "sha256:21dba70935f8f14f59199087ee440e16bec5dc567d8449b2cedf0c59c592abb1";
const REMEDY: &str = "semctx index --record";

type Failure = Box<dyn std::error::Error>;

#[cfg(all(unix, feature = "native-only"))]
pub(crate) mod excluded_python;
#[cfg(all(unix, feature = "native-only"))]
pub(crate) mod sql_v2;
#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "sql-v2-windows-ordinary-first-record-preview"
))]
mod windows_sql_v2;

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
                    let exit = match health["coverage"]["status"].as_str()? {
                        "complete" => 0,
                        "partial" => 2,
                        _ => 3,
                    };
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
        let observation = observe_windows_recorded_python_replacement(&anchor, &version).ok()?;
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
            observe_current_recorded_python_workspace_index(&anchor, &version).ok()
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
                observe_ordinary_python_workspace_index(root, &version).ok()
            });
            #[cfg(windows)]
            return crate::index_python::profiled_workspace_anchor(root).and_then(|anchor| {
                observe_windows_profiled_python_workspace_index(&anchor, &version).ok()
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
        let exit = match health["coverage"]["status"].as_str()? {
            "complete" => 0,
            "partial" => 2,
            _ => 3,
        };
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

pub(crate) fn render_status(
    status: &Value,
    as_json: bool,
) -> Option<(String, Option<String>, i32)> {
    let exit = if status["canRunHighRiskControl"] == true {
        0
    } else {
        3
    };
    let warning = status_warning(status);
    let rendered = if as_json {
        canonical_json(status).ok()?
    } else {
        render_status_text(status)?
    };
    Some((rendered, warning, exit))
}

pub(crate) fn status_warning(status: &Value) -> Option<String> {
    status["reasons"]
        .as_array()?
        .iter()
        .any(|reason| reason == "SEMANTIC_LIFECYCLE_INVALID")
        .then(|| {
            let prefix = paint("WARN", 33, color_enabled());
            format!("{prefix} Run semctx semantic check; for EVIDENCE_BASELINE_STALE, recover with semctx index --record.")
        })
}

pub(crate) fn color_enabled() -> bool {
    io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

pub(crate) fn paint(text: &str, code: u8, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn reason_text(reasons: &Value, limit: usize) -> Option<String> {
    Some(
        reasons
            .as_array()?
            .iter()
            .take(limit)
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?
            .join(", "),
    )
}

pub(crate) fn render_status_text(report: &Value) -> Option<String> {
    let mut output = report["verdict"].as_str()?.to_owned();
    let reasons = reason_text(&report["reasons"], usize::MAX)?;
    if !reasons.is_empty() {
        write!(output, ": {reasons}").ok()?;
    }
    for entry in report["explanation"].as_array()? {
        write!(
            output,
            "\n  {}: {}",
            entry["code"].as_str()?,
            entry["detail"].as_str()?
        )
        .ok()?;
        if let Some(remedy) = entry["remedy"].as_str() {
            write!(output, " (remedy: {remedy})").ok()?;
        }
    }
    Some(output)
}

pub(crate) fn render_health_text(report: &Value, color: bool) -> Option<String> {
    let binding = report["binding"]["status"].as_str()?;
    let freshness = report["freshness"]["verdict"].as_str()?;
    let capable = if report["freshness"]["canRunHighRiskControl"].as_bool()? {
        "yes"
    } else {
        "no"
    };
    let coverage = &report["coverage"];
    let coverage_status = coverage["status"].as_str()?;
    let diagnostics = report["workspace"]["diagnostics"]
        .as_array()
        .map_or(0, Vec::len);
    let top = |reasons: &Value| -> Option<String> {
        let reasons = reason_text(reasons, 5)?;
        Some(if reasons.is_empty() {
            "none".to_owned()
        } else {
            reasons
        })
    };
    Some(format!(
        "\n{}\n  binding              {binding}\n  freshness            {freshness} (high-risk capable: {capable})\n  coverage             {coverage_status} ({}/{} selected, {} excluded)\n  outcomes             analyzed {}, disabled {}, unsupported {}, failed {}\n  workspace diagnostics {diagnostics}\n  top coverage reasons {}\n  top freshness reasons {}",
        paint("Index health", 1, color),
        coverage["selected"],
        coverage["candidates"],
        coverage["excluded"],
        coverage["analyzed"],
        coverage["disabled"],
        coverage["unsupported"],
        coverage["failed"],
        top(&report["reasonSummary"])?,
        top(&report["freshness"]["reasons"])?,
    ))
}

pub(crate) fn tool_version() -> Option<String> {
    let package: Value =
        serde_json::from_str(include_str!("../../../packages/app-services/package.json")).ok()?;
    Some(format!(
        "{}@{}",
        package["name"].as_str()?,
        package["version"].as_str()?
    ))
}

pub(crate) fn mcp_status(root: &Path) -> Option<Value> {
    status_at(root, &tool_version()?).ok()
}

pub(crate) fn mcp_index_health(root: &Path) -> Option<Value> {
    let (status, plane) = assess_index(root, &tool_version()?).ok()?;
    index_health(&status, &plane).ok()
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn mcp_python_workspace(root: &Path) -> Option<RecordedPythonWorkspace> {
    let version = tool_version()?;
    semctx_python_extract::with_workspace_extraction_reuse(|| {
        observe_ordinary_python_workspace_index(root, &version).ok()
    })
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn mcp_python_workspace_health(root: &Path) -> Option<Value> {
    let observed = mcp_python_workspace(root)?;
    index_health_projection(
        &observed.status,
        &observed.plane,
        HealthProducer::PythonWorkspace,
    )
    .ok()
}

#[cfg(feature = "native-only")]
pub(crate) fn setup_sql_health(
    root: &Path,
    prepared: &semctx_sql_index::PreparedIndex,
    git_evidence: &Value,
    baseline: &crate::index_record::Baseline,
) -> Result<Value, Failure> {
    let (snapshot, indexed) = read_index(root)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, prepared, git_evidence)?;
    if seal != prepared.seal || !baseline.still_matches(root) {
        return Err(
            "published setup index or baseline differs from the verified generation".into(),
        );
    }
    let status = if baseline.is_stale(git_evidence) {
        stale_baseline_status()
    } else {
        status_report(seal)?
    };
    index_health(&status, &plane)
}

fn parse_meta(raw: Option<&str>) -> Result<Value, Failure> {
    Ok(serde_json::from_str(
        raw.ok_or("missing snapshot metadata")?,
    )?)
}

fn read_plane_binding(
    snapshot: &IndexHealthSnapshot,
    indexed: &IndexedInputs,
) -> Result<Value, Failure> {
    read_plane_binding_for_references(snapshot, indexed, &json!([]))
}

fn read_plane_binding_for_references(
    snapshot: &IndexHealthSnapshot,
    indexed: &IndexedInputs,
    references: &Value,
) -> Result<Value, Failure> {
    let plane = parse_meta(snapshot.plane_a_index_snapshot.as_deref())?;
    let registry = parse_meta(snapshot.unresolved_reference_index.as_deref())?;
    let registry_hash = digest_canonical(references)?;
    if indexed.schema_version != 2
        || indexed.attestation_set_hash.is_some()
        || snapshot.attestation_index.is_some()
        || plane["schemaVersion"] != 1
        || plane["sidecarDigest"] != digest_canonical(&plane["sidecar"])?
        || plane["workspaceDigest"] != digest_canonical(&plane["workspace"])?
        || digest_canonical(&plane)? != indexed.inputs.plane_a_index_snapshot_hash
        || plane["unresolvedReferenceIndexHash"] != registry_hash
        || registry["schemaVersion"] != 1
        || registry["kind"] != "plane_a_unresolved_reference_index"
        || registry["indexHash"] != registry_hash
        || registry["references"] != *references
    {
        return Err("unsupported or unbound persisted SQL index".into());
    }
    Ok(plane)
}

fn verify_index_binding(
    snapshot: &IndexHealthSnapshot,
    indexed: &IndexedInputs,
    expected: &semctx_sql_index::PreparedIndex,
) -> Result<Value, Failure> {
    let plane = read_plane_binding_for_references(
        snapshot,
        indexed,
        expected
            .rows
            .get("unresolvedReferences")
            .unwrap_or(&json!([])),
    )?;
    let observed = parse_meta(snapshot.observed_hunk_index.as_deref())?;
    let expected_observed = parse_meta(
        expected
            .metadata
            .get("control_observed_hunks_v1")
            .map(String::as_str),
    )?;
    if observed != expected_observed
        || observed["indexHash"] != indexed.observed_hunk_index_hash
        || observed["workingDiffHash"].as_str() != indexed.inputs.working_diff_hash.as_deref()
    {
        return Err("invalid persisted observed-hunk index".into());
    }
    Ok(plane)
}

fn read_index(root: &Path) -> Result<(IndexHealthSnapshot, IndexedInputs), Failure> {
    let snapshot =
        read_checkpointed_index_health_snapshot(root).map_err(|error| format!("{error:?}"))?;
    let indexed: IndexedInputs = serde_json::from_str(
        snapshot
            .control_index_snapshot
            .as_deref()
            .ok_or("missing control record")?,
    )?;
    if !canonical_recorded_time(&indexed.captured_at) {
        return Err("unsupported control capture time".into());
    }
    Ok((snapshot, indexed))
}

fn assess_checkpointed_index(
    snapshot: IndexHealthSnapshot,
    indexed: IndexedInputs,
    expected: &semctx_sql_index::PreparedIndex,
    git_evidence: &Value,
) -> Result<(Value, Value), Failure> {
    let current = |key| -> Result<String, Failure> {
        expected.seal[key]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("missing observed seal field: {key}").into())
    };
    let head_commit = expected.seal["headAtCapture"]
        .as_str()
        .ok_or("missing observed head")?;
    if git_evidence["headCommit"] != head_commit {
        return Err("independent Git observations disagree".into());
    }
    let plane = verify_index_binding(&snapshot, &indexed, expected)?;
    let expected_plane = parse_meta(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .map(String::as_str),
    )?;
    if plane != expected_plane {
        return Err("unsupported Plane A capture".into());
    }
    let store_schema_version = snapshot
        .schema_version
        .as_deref()
        .ok_or("missing schema version")?
        .parse()?;
    let plane_a_index_snapshot_hash = indexed.inputs.plane_a_index_snapshot_hash.clone();
    let rows = if expected.rows.get("unresolvedReferences").is_some() {
        decode_markdown_relation_facts(snapshot)?
    } else {
        decode_index_facts(snapshot)?
    };
    let repository_graph_hash = semctx_index_publication::repository_facts_hash(&rows)?;
    let seal = assemble_seal(&SealInput {
        current: ObservedInputs {
            repository_root: current("repositoryRoot")?,
            head_commit: head_commit.to_owned(),
            repository_graph_hash,
            semantic_model_hash: current("semanticModelHash")?,
            analysis_input_hash: current("analysisInputHash")?,
            working_diff_hash: Some(current("workingDiffHash")?),
            plane_a_index_snapshot_hash,
            store_schema_version,
            tool_version: current("toolVersion")?,
        },
        indexed,
    })
    .map_err(|error| format!("{error:?}"))?;
    Ok((seal, plane))
}

pub(crate) fn authored_query_status(
    root: &Path,
    expected: &semctx_sql_index::PreparedIndex,
    git: &Value,
) -> Option<Value> {
    let (snapshot, indexed) = read_index(root).ok()?;
    let (seal, _) = assess_checkpointed_index(snapshot, indexed, expected, git).ok()?;
    status_report(seal).ok()
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn rebuilt_python_replacement_health(
    root: &Path,
    expected: &semctx_sql_index::PreparedIndex,
    git: &Value,
) -> Result<Value, Failure> {
    let (snapshot, indexed) = read_index(root)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, expected, git)?;
    if seal != expected.seal {
        return Err("the rebuilt Python generation differs from its verified replacement".into());
    }
    let status = status_report(seal)?;
    if status["verdict"] != "DIRTY_KNOWN" {
        return Err("expected a bound dirty Python generation".into());
    }
    index_health(&status, &plane)
}

pub(crate) fn status_report(seal: Value) -> Result<Value, Failure> {
    let short_head = |key| -> Result<&str, Failure> {
        let head = seal[key].as_str().ok_or("expected observed head")?;
        Ok(if head.len() == 40 { &head[..12] } else { head })
    };
    let mut reasons = Vec::new();
    let mut explanation = Vec::new();
    for (current, recorded, reason, detail) in [
        (
            "repositoryRoot",
            "indexedRepositoryRoot",
            "REPOSITORY_ROOT_MISMATCH",
            format!(
                "the index was sealed for {}, this repository is {}",
                seal["indexedRepositoryRoot"]
                    .as_str()
                    .ok_or("missing indexed root")?,
                seal["repositoryRoot"]
                    .as_str()
                    .ok_or("missing current root")?
            ),
        ),
        (
            "headAtCapture",
            "indexedHeadCommit",
            "HEAD_MISMATCH",
            format!(
                "the index was sealed at {}, HEAD is now {}",
                short_head("indexedHeadCommit")?,
                short_head("headAtCapture")?
            ),
        ),
        (
            "repositoryGraphHash",
            "indexedRepositoryGraphHash",
            "REPOSITORY_GRAPH_MISMATCH",
            "the stored repository graph no longer hashes to the sealed graph".to_owned(),
        ),
        (
            "semanticModelHash",
            "indexedSemanticModelHash",
            "SEMANTIC_MODEL_MISMATCH",
            ".semctx/semantic changed since the index was sealed".to_owned(),
        ),
        (
            "analysisInputHash",
            "indexedAnalysisInputHash",
            "ANALYSIS_INPUT_MISMATCH",
            "the analyzed files or the analysis configuration changed since the index was sealed"
                .to_owned(),
        ),
        (
            "workingDiffHash",
            "indexedWorkingDiffHash",
            "WORKING_DIFF_MISMATCH",
            "the uncommitted changes differ from those present when the index was sealed"
                .to_owned(),
        ),
        (
            "storeSchemaVersion",
            "indexedStoreSchemaVersion",
            "STORE_SCHEMA_MISMATCH",
            format!(
                "the store schema is {}, the index was sealed under {}",
                seal["storeSchemaVersion"], seal["indexedStoreSchemaVersion"]
            ),
        ),
        (
            "toolVersion",
            "indexedToolVersion",
            "TOOL_VERSION_MISMATCH",
            format!(
                "the index was sealed by {}, this is {}",
                seal["indexedToolVersion"]
                    .as_str()
                    .ok_or("missing indexed tool version")?,
                seal["toolVersion"]
                    .as_str()
                    .ok_or("missing current tool version")?
            ),
        ),
    ] {
        if seal[current] != seal[recorded] {
            reasons.push(reason);
            explanation
                .push(json!({"reason":reason,"code":reason,"detail":detail,"remedy":REMEDY}));
        }
    }
    let fresh = reasons.is_empty();
    let dirty = fresh && seal["workingDiffHash"] != CLEAN_WORKING_DIFF;
    if dirty {
        let reason = "WORKING_TREE_DIRTY";
        reasons.push(reason);
        explanation.push(json!({
            "reason": reason, "code": reason,
            "detail": "the seal covers uncommitted changes; it is valid for this exact working tree only",
            "remedy": format!("commit or stash, then {REMEDY}"),
        }));
    }
    Ok(json!({
        "schemaVersion": 1, "kind": "control_freshness_status",
        "basis": "control_index_snapshot_v1", "verdict": if dirty { "DIRTY_KNOWN" } else if fresh { "FRESH" } else { "STALE" },
        "canRunHighRiskControl": fresh, "reasons": reasons, "freshnessSeal": seal,
        "explanation": explanation
    }))
}

pub(crate) fn optional_baseline(root: &Path) -> Result<Option<Vec<u8>>, Failure> {
    let path = root.join(".semctx/verification-state.json");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(metadata) if metadata.is_file() && metadata.len() < 4096 => Ok(Some(fs::read(path)?)),
        _ => Err("unsupported verification baseline file".into()),
    }
}

fn valid_baseline(bytes: &[u8]) -> Result<Value, Failure> {
    let state: Value = serde_json::from_slice(bytes)?;
    if state["version"] != 3
        || !matches!(state["verdict"].as_str(), Some("PASS" | "WARN" | "BLOCK"))
        || !state["recordedAt"]
            .as_str()
            .is_some_and(canonical_recorded_time)
        || !state["headCommit"]
            .as_str()
            .is_some_and(|value| (40..=64).contains(&value.len()) && lowercase_hex(value))
        || [
            "analyzedSourceHash",
            "workingStateHash",
            "contentStateHash",
            "repositoryStateHash",
            "indexStateHash",
            "headTreeHash",
        ]
        .into_iter()
        .any(|key| !valid_digest(&state[key]))
    {
        return Err("unsupported verification baseline".into());
    }
    Ok(state)
}

fn valid_digest(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .is_some_and(|value| value.len() == 64 && lowercase_hex(value))
}

fn check_baseline(baseline: Option<&[u8]>, current: &Value) -> Result<(), Failure> {
    let Some(baseline) = baseline else {
        return Ok(());
    };
    let state = valid_baseline(baseline)?;
    if ["contentStateHash", "repositoryStateHash"]
        .into_iter()
        .any(|key| state[key] != current[key])
    {
        return Err("stale verification baseline".into());
    }
    Ok(())
}

pub(crate) fn canonical_recorded_time(stamp: &str) -> bool {
    let bytes = stamp.as_bytes();
    if bytes.len() != 24
        || !bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            10 => *byte == b'T',
            13 | 16 => *byte == b':',
            19 => *byte == b'.',
            23 => *byte == b'Z',
            _ => byte.is_ascii_digit(),
        })
    {
        return false;
    }
    let part = |start, end| {
        bytes[start..end]
            .iter()
            .fold(0_u8, |number, digit| number * 10 + (digit - b'0'))
    };
    let year = i32::from(part(0, 2)) * 100 + i32::from(part(2, 4));
    time::Month::try_from(part(5, 7))
        .is_ok_and(|month| time::Date::from_calendar_date(year, month, part(8, 10)).is_ok())
        && time::Time::from_hms(part(11, 13), part(14, 16), part(17, 19)).is_ok()
}

fn lowercase_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| matches!(byte,b'0'..=b'9' | b'a'..=b'f'))
}

fn status_at(root: &Path, tool_version: &str) -> Result<Value, Failure> {
    assess_index(root, tool_version)
        .map(|result| result.0)
        .or_else(|_| observe_stale_status(root, tool_version))
}

pub(crate) const STALE_BASELINE_UNKNOWN: &str = "Could not confirm index binding (UNSEALED: SEMANTIC_LIFECYCLE_INVALID); impact is reported without a freshness proof. Run semctx semantic check; for EVIDENCE_BASELINE_STALE, recover with semctx index --record.";

#[derive(PartialEq)]
pub(crate) struct StaleSqlIndex {
    pub rows: Value,
    pub binding: String,
}

pub(crate) fn read_stale_sql_index(
    root: &Path,
    git: &Value,
    capture: &Value,
    version: &str,
) -> Result<StaleSqlIndex, Failure> {
    let (snapshot, indexed) = read_index(root)?;
    let baseline = optional_baseline(root)?.ok_or("missing stale verification baseline")?;
    let state = valid_baseline(&baseline)?;
    if state["contentStateHash"] == git["contentStateHash"]
        || state["repositoryStateHash"] == git["repositoryStateHash"]
        || ["headCommit", "headTreeHash", "indexStateHash"]
            .into_iter()
            .any(|key| state[key] != git[key])
    {
        return Err("outside stale tracked-edit scope".into());
    }
    let expected = semctx_sql_index::prepare_index(root, capture, &indexed.captured_at, version)?;
    let plane = read_plane_binding(&snapshot, &indexed)?;
    let working_diff = indexed
        .inputs
        .working_diff_hash
        .as_deref()
        .ok_or("missing stored working diff digest")?;
    let observed = parse_meta(snapshot.observed_hunk_index.as_deref())?;
    let sidecar = &plane["sidecar"];
    if snapshot.schema_version.as_deref() != Some(semctx_index_write::SCHEMA_VERSION)
        || indexed.inputs.store_schema_version.to_string() != semctx_index_write::SCHEMA_VERSION
        || indexed.inputs.head_commit != git["headCommit"]
        || indexed.inputs.repository_root != expected.seal["repositoryRoot"]
        || indexed.inputs.tool_version != version
        || indexed.inputs.semantic_model_hash != expected.seal["semanticModelHash"]
        || sidecar["producerConfigurationDigest"] != digest_canonical(&capture["config"])?
        || plane["repositoryGraphHash"] != indexed.inputs.repository_graph_hash
        || !read_stale_hunks(
            &observed,
            &indexed,
            working_diff,
            capture["repositoryIdentity"]
                .as_str()
                .ok_or("missing repository identity")?,
        )?
    {
        return Err("unsupported stale verification index binding".into());
    }
    let binding = digest_canonical(
        &json!({"control": snapshot.control_index_snapshot, "baseline": baseline}),
    )?;
    let rows = decode_index_facts(snapshot)?;
    if semctx_index_publication::repository_facts_hash(&rows)?
        != indexed.inputs.repository_graph_hash
    {
        return Err("stale verification store facts differ from their binding".into());
    }
    Ok(StaleSqlIndex { rows, binding })
}

fn read_stale_hunks(
    observed: &Value,
    indexed: &IndexedInputs,
    working_diff: &str,
    identity: &str,
) -> Result<bool, Failure> {
    let payload = json!({
        "schemaVersion": 1,
        "repositoryIdentity": identity,
        "workingDiffHash": working_diff,
        "hunks": observed["hunks"],
    });
    let mut expected = payload.clone();
    expected["indexHash"] = json!(digest_canonical(&payload)?);
    let hunks = observed["hunks"]
        .as_array()
        .ok_or("invalid stored observed hunks")?;
    Ok(observed == &expected
        && valid_digest(&observed["workingDiffHash"])
        && observed["indexHash"] == indexed.observed_hunk_index_hash
        && !hunks.iter().any(|hunk| {
            hunk["schemaVersion"] != 1
                || hunk["repositoryIdentity"] != identity
                || !valid_digest(&hunk["identity"])
                || hunk["rawHunkBytes"]["encoding"] != "base64"
                || !hunk["rawHunkBytes"]["value"].is_string()
        }))
}

fn observe_stale_status(root: &Path, version: &str) -> Result<Value, Failure> {
    let git = semctx_verification_state_native::capture_recordable_git_observation(root)?;
    let capture = semctx_sql_index::capture(root)?;
    let stale = read_stale_sql_index(root, &git.0, &capture, version)?;
    if semctx_verification_state_native::capture_recordable_git_observation(root)? != git
        || semctx_sql_index::capture(root)? != capture
        || read_stale_sql_index(root, &git.0, &capture, version)? != stale
    {
        return Err("stale verification inputs changed during freshness capture".into());
    }
    Ok(stale_baseline_status())
}

#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) fn doctor_staged_sql_health(root: &Path, mut config: Value) -> Option<Value> {
    use semctx_index_publication::{canonical_repository_path, repository_facts_hash};
    use semctx_index_snapshot::decode_sql_facts;
    use semctx_verification_state_native::capture_staged_git_state;

    let git = capture_staged_git_state(root).ok()?;
    let baseline = optional_baseline(root).ok()??;
    let state = valid_baseline(&baseline).ok()?;
    if git["repositoryStateHash"] != git["indexStateHash"]
        || git["indexStateHash"] == git["headTreeHash"]
        || state["headCommit"] != git["headCommit"]
        || state["headTreeHash"] != git["headTreeHash"]
        || state["indexStateHash"] != git["headTreeHash"]
        || state["repositoryStateHash"] != git["headTreeHash"]
        || state["contentStateHash"] == git["contentStateHash"]
    {
        return None;
    }
    let root = canonical_repository_path(root).ok()?;
    config["repositoryRoot"] = json!(root.to_str()?);
    let version = tool_version()?;
    let (snapshot, indexed) = read_index(&root).ok()?;
    let plane = read_plane_binding(&snapshot, &indexed).ok()?;
    let ledger = plane["sidecar"]["discoveryLedger"].as_array()?;
    if config["version"] != 1
        || indexed.inputs.head_commit != git["headCommit"].as_str()?
        || indexed.inputs.repository_root != root.to_str()?.replace('\\', "/")
        || indexed.inputs.tool_version != version
        || indexed.inputs.semantic_model_hash != observe_empty_model(&root).ok()?
        || indexed.inputs.working_diff_hash.as_deref() != Some(CLEAN_WORKING_DIFF)
        || plane["sidecar"]["producerConfigurationDigest"] != digest_canonical(&config).ok()?
        || plane["repositoryGraphHash"] != indexed.inputs.repository_graph_hash
        || snapshot.schema_version.as_deref() != Some(semctx_index_write::SCHEMA_VERSION)
    {
        return None;
    }
    let changes = semctx_git_observation::git_output(
        &root,
        &[
            "diff",
            "--cached",
            "--name-status",
            "-z",
            "--no-renames",
            "HEAD",
            "--",
            ".",
        ],
        256 * 1024 * 1024,
    )
    .ok()?;
    if !changes.status.success() || !changes.stderr.is_empty() {
        return None;
    }
    let text = std::str::from_utf8(&changes.stdout)
        .ok()?
        .strip_suffix('\0')?;
    let fields = text.split('\0').collect::<Vec<_>>();
    let records = fields.chunks_exact(2);
    if !records.remainder().is_empty()
        || !records.into_iter().all(|change| {
            change[0] == "M"
                && ledger.iter().any(|entry| {
                    entry["selectionDecision"] == "selected"
                        && entry["scope"]["language"] == "sql"
                        && entry["scope"]["selectedPaths"] == json!([change[1]])
                })
        })
    {
        return None;
    }
    let facts = decode_sql_facts(snapshot).ok()?;
    if repository_facts_hash(&facts).ok()? != indexed.inputs.repository_graph_hash
        || capture_staged_git_state(&root).ok()? != git
        || optional_baseline(&root).ok()?? != baseline
    {
        return None;
    }
    index_health(&stale_baseline_status(), &plane).ok()
}

pub(crate) fn stale_baseline_status() -> Value {
    json!({
        "schemaVersion": 1, "kind": "control_freshness_status", "basis": "control_index_snapshot_v1",
        "verdict": "UNSEALED", "canRunHighRiskControl": false,
        "reasons": ["SEMANTIC_LIFECYCLE_INVALID"], "freshnessSeal": null,
        "explanation": [{
            "reason": "SEMANTIC_LIFECYCLE_INVALID", "code": "EVIDENCE_BASELINE_STALE",
            "detail": "The recorded verification baseline does not match the current analyzed content state. Run semctx index --record to rebuild, verify and record current evidence.",
            "remedy": REMEDY,
        }],
    })
}

fn assess_index(root: &Path, version: &str) -> Result<(Value, Value), Failure> {
    let assessment = assess_sql(root, version).map(|sql| (sql.status, sql.plane));
    #[cfg(feature = "native-only")]
    let assessment = assessment.or_else(|_| assess_setup_sql(root, version));
    #[cfg(all(any(unix, windows), feature = "python-index-preview"))]
    let assessment = assessment.or_else(|_| assess_python(root, version));
    assessment
}

#[cfg(feature = "native-only")]
fn assess_setup_sql(root: &Path, version: &str) -> Result<(Value, Value), Failure> {
    if optional_baseline(root)?.is_some() {
        return Err("setup read requires no verification baseline".into());
    }
    let (snapshot, indexed) = read_index(root)?;
    let evidence = observe_setup_read_head(root)?;
    let capture = semctx_sql_index::capture_for_setup(root, None)?;
    let prepared =
        semctx_sql_index::prepare_setup_index(root, &capture, &indexed.captured_at, version)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, &prepared, &evidence)?;
    if seal != prepared.seal
        || observe_setup_read_head(root)? != evidence
        || semctx_sql_index::capture_for_setup(root, None)? != capture
        || optional_baseline(root)?.is_some()
    {
        return Err("setup index or source observations differ from publication".into());
    }
    let (snapshot, indexed) = read_index(root)?;
    let (observed_seal, observed_plane) =
        assess_checkpointed_index(snapshot, indexed, &prepared, &evidence)?;
    if observed_seal != seal || observed_plane != plane {
        return Err("setup index changed during capture".into());
    }
    Ok((status_report(seal)?, plane))
}

#[cfg(feature = "native-only")]
fn observe_setup_read_head(root: &Path) -> Result<Value, Failure> {
    let git = |args: &[&str]| -> Result<String, Failure> {
        let command = ["-c", "core.fsmonitor=false"]
            .into_iter()
            .chain(args.iter().copied())
            .collect::<Vec<_>>();
        let output = semctx_git_observation::git_output(root, &command, 1024 * 1024)?;
        if !output.status.success() || !output.stderr.is_empty() {
            return Err("setup Git observation refused".into());
        }
        Ok(String::from_utf8(output.stdout)?)
    };
    let tracked = git(&["ls-files", "--cached", "-v", "-z"])?;
    let paths = tracked
        .strip_suffix('\0')
        .ok_or("incomplete setup tracked inventory")?
        .split('\0')
        .map(|record| {
            record
                .strip_prefix("H ")
                .filter(|path| !path.is_empty())
                .ok_or("unsupported setup tracked path")
        })
        .collect::<Result<Vec<_>, _>>()?;
    for paths in paths.chunks(32) {
        let mut args = vec!["check-attr", "--all", "-z", "--"];
        args.extend_from_slice(paths);
        let attributes = git(&args)?;
        if attributes.is_empty() {
            continue;
        }
        let fields = attributes
            .strip_suffix('\0')
            .ok_or("incomplete setup attribute evidence")?
            .split('\0')
            .collect::<Vec<_>>();
        let mut chunks = fields.chunks_exact(3);
        if !chunks.remainder().is_empty()
            || chunks.any(|entry| {
                !paths.contains(&entry[0])
                    || entry[1].is_empty()
                    || entry[2].is_empty()
                    || matches!(entry[1], "filter" | "ident" | "working-tree-encoding")
            })
        {
            return Err("unsupported setup Git attributes".into());
        }
    }
    let head = git(&["rev-parse", "--verify", "HEAD"])?;
    let head = head.trim_end_matches(['\r', '\n']);
    if !matches!(head.len(), 40 | 64) || !lowercase_hex(head) {
        return Err("invalid setup Git HEAD".into());
    }
    Ok(json!({"headCommit": head}))
}

#[cfg(unix)]
fn prepare_observed_sql(
    root: &Path,
    observed: &Value,
    indexed: &IndexedInputs,
    tool_version: &str,
    model: Option<&semctx_index_publication::TargetSemanticRead>,
) -> Result<semctx_sql_index::PreparedIndex, Failure> {
    match model {
        Some(model) => semctx_sql_index::reconstruct_authored_clean_index(
            root,
            observed,
            &indexed.captured_at,
            tool_version,
            &model.normalized_model(),
        ),
        None => semctx_sql_index::prepare_index(root, observed, &indexed.captured_at, tool_version),
    }
}

struct SqlAssessment {
    status: Value,
    plane: Value,
    #[cfg(unix)]
    prepared: semctx_sql_index::PreparedIndex,
}

#[cfg(unix)]
pub(crate) fn sealed_dirty_sql_graph_inputs(root: &Path, status: &Value) -> Option<(Value, Value)> {
    let observed = assess_sql(root, &tool_version()?).ok()?;
    if &observed.status != status
        || observed.status["verdict"] != "DIRTY_KNOWN"
        || observe_empty_model(root).ok()? != status["freshnessSeal"]["semanticModelHash"]
        || semctx_index_publication::repository_facts_hash(&observed.prepared.rows).ok()?
            != status["freshnessSeal"]["repositoryGraphHash"]
    {
        return None;
    }
    let hunk_index = parse_meta(
        observed
            .prepared
            .metadata
            .get("control_observed_hunks_v1")
            .map(String::as_str),
    )
    .ok()?;
    Some((observed.prepared.rows, hunk_index))
}

fn assess_sql(root: &Path, tool_version: &str) -> Result<SqlAssessment, Failure> {
    let verified = semctx_verification_state_native::capture_recordable_git_observation(root)?;
    let observed = semctx_sql_index::capture(root)?;
    let baseline = optional_baseline(root)?;
    check_baseline(baseline.as_deref(), &verified.0)?;
    let (snapshot, indexed) = read_index(root)?;
    #[cfg(unix)]
    let target_model = semctx_index_publication::TargetSemanticRead::observe(root).ok();
    #[cfg(unix)]
    let expected = prepare_observed_sql(
        root,
        &observed,
        &indexed,
        tool_version,
        target_model.as_ref(),
    )?;
    #[cfg(not(unix))]
    let expected =
        semctx_sql_index::prepare_index(root, &observed, &indexed.captured_at, tool_version)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, &expected, &verified.0)?;
    if semctx_verification_state_native::capture_recordable_git_observation(root)? != verified
        || semctx_sql_index::capture(root)? != observed
        || optional_baseline(root)? != baseline
    {
        return Err("repository inputs changed during freshness capture".into());
    }
    #[cfg(unix)]
    let model_matches = match &target_model {
        Some(model) => model.still_matches(root),
        None => observe_empty_model(root).is_ok(),
    };
    #[cfg(not(unix))]
    let model_matches = observe_empty_model(root).is_ok();
    if !model_matches {
        return Err("semantic inputs changed during freshness capture".into());
    }
    Ok(SqlAssessment {
        status: status_report(seal)?,
        plane,
        #[cfg(unix)]
        prepared: expected,
    })
}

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
#[derive(PartialEq)]
pub(crate) struct ControlAttestationSqlObservation {
    pub(crate) status: Value,
    pub(crate) attestation_set_hash: Option<String>,
    pub(crate) attestation_index: Option<String>,
    pub(crate) evidence: Value,
}

#[cfg(all(
    unix,
    any(
        feature = "unix-mcp-transition-authorization-proof",
        feature = "unix-mcp-deletion-authorization-proof"
    )
))]
pub(crate) fn observe_control_attestation_sql(
    root: &Path,
) -> Option<ControlAttestationSqlObservation> {
    use crate::anchored_local_read::{RetainedInput, same_snapshot};
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
    use std::ffi::OsStr;

    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
    let root = anchor.root_path();
    let workspace = anchor.current_workspace().ok()?;
    let config_name = OsStr::new("config.json");
    let config = RetainedInput::open(workspace, config_name).ok()?;
    semctx_index_snapshot::checkpointed_database_path(root).ok()?;
    let handle = openat(
        workspace,
        "semctx.db",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .ok()?;
    let checkpoint = fstat(&handle).ok()?;
    if FileType::from_raw_mode(checkpoint.st_mode) != FileType::RegularFile
        || checkpoint.st_nlink != 1
    {
        return None;
    }
    let baseline = optional_baseline(root).ok()?;
    if baseline.is_some() {
        return None;
    }
    let semantic =
        semctx_index_publication::EmptySemanticRead::observe_at(anchor.current_workspace().ok()?)
            .ok()?;
    let git = semctx_verification_state_native::capture_recordable_git_observation(root).ok()?;
    let capture = semctx_sql_index::capture(root).ok()?;
    let mut config_projection =
        match semctx_config_projection::project_config(std::str::from_utf8(&config.bytes).ok()?) {
            semctx_config_projection::ConfigProjection::Parsed(projected) => projected.into_json(),
            _ => return None,
        };
    config_projection["repositoryRoot"] = json!(root.to_str()?);
    if capture["config"] != config_projection {
        return None;
    }
    let observed = assess_control_attestation_sql(
        root,
        &capture,
        &git.0,
        read_checkpointed_index_health_snapshot(root).ok()?,
    )?;
    if semctx_verification_state_native::capture_recordable_git_observation(root).ok()? != git
        || semctx_sql_index::capture(root).ok()? != capture
        || optional_baseline(root).ok()? != baseline
        || !semantic.still_matches_at(anchor.current_workspace().ok()?)
        || !config
            .matches(RetainedInput::open(anchor.current_workspace().ok()?, config_name).ok()?)
            .ok()?
        || !same_snapshot(&checkpoint, &fstat(&handle).ok()?)
        || !same_snapshot(
            &checkpoint,
            &statat(workspace, "semctx.db", AtFlags::SYMLINK_NOFOLLOW).ok()?,
        )
    {
        return None;
    }
    semctx_index_snapshot::checkpointed_database_path(root).ok()?;
    anchor.current_workspace().ok()?;
    Some(observed)
}

#[cfg(all(
    windows,
    any(
        feature = "windows-mcp-transition-authorization-proof",
        feature = "windows-mcp-deletion-authorization-proof"
    )
))]
#[path = "index_read/windows_control_attestation.rs"]
mod windows_control_attestation;
#[cfg(all(
    windows,
    any(
        feature = "windows-mcp-transition-authorization-proof",
        feature = "windows-mcp-deletion-authorization-proof"
    )
))]
pub(crate) use windows_control_attestation::observe_control_attestation_sql;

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
fn assess_control_attestation_sql(
    root: &Path,
    capture: &Value,
    git: &Value,
    mut snapshot: IndexHealthSnapshot,
) -> Option<ControlAttestationSqlObservation> {
    let indexed: Value = parse_meta(snapshot.control_index_snapshot.as_deref()).ok()?;
    let (status, attestation_set_hash, attestation_index, evidence) = if indexed["schemaVersion"]
        == 1
    {
        semctx_index_snapshot::decode_sql_facts(snapshot).ok()?;
        (
            json!({
                "verdict": "UNSEALED", "reasons": ["INDEX_SNAPSHOT_INVALID"],
                "freshnessSeal": null, "canRunHighRiskControl": false,
            }),
            None,
            None,
            Value::Null,
        )
    } else {
        let mut indexed: IndexedInputs = serde_json::from_value(indexed).ok()?;
        if !canonical_recorded_time(&indexed.captured_at) {
            return None;
        }
        let attestation_set_hash = indexed.attestation_set_hash.take();
        if attestation_set_hash
            .as_ref()
            .is_some_and(|hash| !valid_digest(&json!(hash)))
        {
            return None;
        }
        let attestation_index = snapshot.attestation_index.take();
        let expected =
            semctx_sql_index::prepare_index(root, capture, &indexed.captured_at, &tool_version()?)
                .ok()?;
        let (seal, _) = assess_checkpointed_index(snapshot, indexed, &expected, git).ok()?;
        let status = status_report(seal).ok()?;
        let evidence = control_attestation_evidence(&status, &expected)?;
        (status, attestation_set_hash, attestation_index, evidence)
    };
    Some(ControlAttestationSqlObservation {
        status,
        attestation_set_hash,
        attestation_index,
        evidence,
    })
}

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
fn control_attestation_evidence(
    status: &Value,
    expected: &semctx_sql_index::PreparedIndex,
) -> Option<Value> {
    if status["verdict"] != "FRESH" {
        return Some(Value::Null);
    }
    if status["freshnessSeal"] != expected.seal {
        return None;
    }
    expected.rows["evidence"].as_array()?;
    Some(expected.rows["evidence"].clone())
}

#[cfg(all(test, unix, feature = "unix-mcp-transition-authorization-proof"))]
#[test]
fn transition_uses_evidence_only_from_the_independently_prepared_fresh_generation() {
    let extract = json!([{"id": "evidence:account", "sourceKind": "code"}]);
    let seal = json!({
        "repositoryGraphHash": "sha256:independent",
        "indexedRepositoryGraphHash": "sha256:independent",
        "analysisInputHash": "sha256:analysis",
    });
    let expected = semctx_sql_index::PreparedIndex {
        rows: json!({"evidence": extract}),
        metadata: Default::default(),
        seal,
    };
    let mut observation = json!({"verdict": "FRESH", "freshnessSeal": expected.seal});
    assert_eq!(
        control_attestation_evidence(&observation, &expected),
        Some(extract)
    );

    let divergent_facts = json!({"evidence":[{"id":"evidence:other","sourceKind":"code"}],
        "graph":{"nodes":[],"edges":[]},"claims":[]});
    let divergent = semctx_index_publication::repository_facts_hash(&divergent_facts).unwrap();
    observation["freshnessSeal"]["repositoryGraphHash"] = json!(divergent);
    observation["freshnessSeal"]["indexedRepositoryGraphHash"] = json!(divergent);
    assert_eq!(control_attestation_evidence(&observation, &expected), None);

    observation["verdict"] = json!("STALE");
    assert_eq!(
        control_attestation_evidence(&observation, &expected),
        Some(Value::Null)
    );
}

#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
fn assess_python(root: &Path, tool_version: &str) -> Result<(Value, Value), Failure> {
    let assessment = observe_python_index(root, tool_version)
        .map(|observation| (observation.status, observation.plane))
        .or_else(|_| assess_python_prior_head(root, tool_version));
    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    let assessment = assessment.or_else(|_| {
        observe_python_recovery_replacements(root, tool_version)
            .map(|observation| (observation.status, observation.plane))
    });
    assessment
}

#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
#[derive(PartialEq)]
pub(crate) struct PythonIndexObservation {
    pub(crate) status: Value,
    pub(crate) plane: Value,
    pub(crate) rows: Value,
    pub(crate) config: Value,
    #[cfg(any(
        all(unix, feature = "python-index-first-record-preview"),
        all(windows, feature = "python-index-windows-first-record-proof")
    ))]
    pub(crate) inputs: super::index_python::InputObservation,
    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    pub(crate) semantic_input_hash: String,
    #[cfg(any(
        all(unix, feature = "python-index-first-record-preview"),
        all(windows, feature = "python-index-windows-first-record-proof")
    ))]
    pub(crate) baseline: Option<Vec<u8>>,
}

#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
pub(crate) fn observe_python_index(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_current_python_generation(root, tool_version, super::index_python::reconstruct)
}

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
pub(crate) fn observe_python_workspace_index(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_current_python_generation(
        root,
        tool_version,
        super::index_python::reconstruct_workspace,
    )
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_python_workspace_index_with_docs_links(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_current_python_generation(
        root,
        tool_version,
        super::index_python::reconstruct_workspace_with_docs_links,
    )
}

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
pub(crate) struct RecordedPythonWorkspace {
    pub(crate) status: Value,
    pub(crate) plane: Value,
    pub(crate) verification: semctx_verify_diff::LegacyVerification,
}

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
pub(crate) fn observe_current_recorded_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let clean = observe_recorded_python_workspace_index(anchor, tool_version);
    #[cfg(unix)]
    let clean =
        clean.or_else(|_| observe_recorded_dirty_python_workspace_index(anchor, tool_version));
    clean
}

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
pub(crate) fn observe_recorded_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    use semctx_verification_state_native::capture_baseline;

    let baseline = capture_baseline(anchor.root_path())?;
    observe_clean_python_workspace(
        anchor,
        tool_version,
        &baseline,
        PythonWorkspaceRecordTime::Indexed,
    )
    .map(|(workspace, _)| workspace)
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
fn observe_windows_profiled_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    observe_with_held_windows_python_database(anchor.root_path(), || {
        observe_recorded_python_workspace_index(anchor, tool_version)
    })
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) fn observe_windows_python_workspace_for_verification(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let baseline = semctx_verification_state_native::capture_baseline(anchor.root_path())?;
    observe_held_clean_windows_python_workspace(anchor, tool_version, &baseline)
        .map(|(workspace, _)| workspace)
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) fn observe_held_clean_windows_python_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    let root = anchor.root_path();
    observe_with_held_windows_python_database(root, || {
        observe_clean_python_workspace_with(
            anchor,
            tool_version,
            baseline,
            PythonWorkspaceRecordTime::IndexedWindowsVerification,
            super::index_python::reconstruct_workspace,
            |observed| observed.revalidate(root),
        )
    })
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) fn observe_with_held_windows_python_database<T>(
    root: &Path,
    observe: impl FnOnce() -> Result<T, Failure>,
) -> Result<T, Failure> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };

    let path = semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("{error:?}"))?;
    let database = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    let attributes = database.metadata()?;
    if !attributes.is_file() || attributes.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err("unsupported Windows Python workspace database".into());
    }
    let observation = observe()?;
    let confirmed_path = semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("{error:?}"))?;
    if confirmed_path != path {
        return Err("Windows Python workspace database changed during capture".into());
    }
    Ok(observation)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_ordinary_python_workspace_index(
    root: &Path,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let anchor = crate::index_python::profiled_python_config_anchor(root)
        .ok_or("unsupported ordinary Python configuration")?;
    let root = anchor.root_path();
    if let Ok(links) = semctx_verification_state_native::capture_clean_doc_links(root) {
        let baseline = semctx_verification_state_native::capture_baseline(root)?;
        return observe_linked_python_workspace(
            &anchor,
            tool_version,
            &baseline,
            PythonWorkspaceRecordTime::Indexed,
            &links,
        )
        .map(|(workspace, _)| workspace);
    }
    if !crate::index_python::workspace_manifest_present(root) {
        return Err("missing ordinary Python workspace manifest".into());
    }
    observe_profiled_python_workspace_index(&anchor, tool_version)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_linked_python_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
    clock: PythonWorkspaceRecordTime,
    links: &semctx_verification_state_native::CleanDocLinks,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    observe_clean_python_workspace_with(
        anchor,
        tool_version,
        baseline,
        clock,
        crate::index_python::reconstruct_workspace_with_docs_links,
        |observed| {
            if &observed.git != links.git_state() {
                return Err("tracked docs link generation changed".into());
            }
            observed.revalidate_local(anchor.root_path())?;
            links.revalidate_names()?;
            Ok(())
        },
    )
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_profiled_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let baseline = semctx_verification_state_native::capture_baseline(anchor.root_path())?;
    observe_profiled_python_workspace_generation(anchor, tool_version, &baseline)
        .or_else(|_| {
            crate::index_python::observe_stale_python_workspace(anchor, tool_version, &baseline)
        })
        .map(|(workspace, _)| workspace)
}

#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) fn observe_profiled_python_workspace_generation(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    let clock = PythonWorkspaceRecordTime::Verified;
    observe_clean_python_workspace(anchor, tool_version, baseline, clock)
        .or_else(|_| observe_dirty_python_workspace(anchor, tool_version, baseline, clock))
}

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
#[derive(Clone, Copy)]
pub(crate) enum PythonWorkspaceRecordTime {
    Indexed,
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    ))]
    IndexedWindowsVerification,
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    Verified,
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    LinkedRepeat,
}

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
impl PythonWorkspaceRecordTime {
    fn resolve(
        self,
        seal: &Value,
        _baseline: &semctx_verification_state_native::PriorBaseline,
    ) -> Result<String, Failure> {
        Ok(match self {
            Self::Indexed => seal["indexedAt"]
                .as_str()
                .ok_or("missing index time")?
                .to_owned(),
            #[cfg(all(
                windows,
                target_arch = "x86_64",
                feature = "windows-python-workspace-unflagged-preview"
            ))]
            Self::IndexedWindowsVerification => Self::Indexed.resolve(seal, _baseline)?,
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            Self::Verified => valid_baseline(_baseline.bytes())?["recordedAt"]
                .as_str()
                .ok_or("missing verification time")?
                .to_owned(),
            #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
            Self::LinkedRepeat => {
                let state = valid_baseline(_baseline.bytes())?;
                let recorded = state["recordedAt"]
                    .as_str()
                    .ok_or("missing verification time")?;
                let indexed = seal["indexedAt"]
                    .as_str()
                    .filter(|value| canonical_recorded_time(value))
                    .ok_or("invalid linked workspace index time")?;
                let instant = time::OffsetDateTime::parse(
                    indexed,
                    &time::format_description::well_known::Rfc3339,
                )?;
                if recorded > indexed || instant > time::OffsetDateTime::now_utc() {
                    return Err("unsupported future linked Python verification time".into());
                }
                recorded.to_owned()
            }
        })
    }
}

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
pub(crate) fn observe_clean_python_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
    clock: PythonWorkspaceRecordTime,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    observe_clean_python_workspace_with(
        anchor,
        tool_version,
        baseline,
        clock,
        super::index_python::reconstruct_workspace,
        |_| Ok(()),
    )
}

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
pub(crate) fn observe_clean_python_workspace_with(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
    clock: PythonWorkspaceRecordTime,
    reconstruct: ReconstructPython,
    finish: impl FnOnce(&super::index_python::InputObservation) -> Result<(), Failure>,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    use semctx_verification_state_native::{
        fingerprint_verification_source, verification_state_bytes,
    };

    let root = anchor.root_path();
    #[cfg(unix)]
    anchor.current_workspace()?;
    let (snapshot, indexed) = read_index(root)?;
    let (expected, observed) = reconstruct(root, &indexed.captured_at, tool_version)?;
    let git = &observed.git;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, &expected, git)?;
    if seal != expected.seal {
        return Err("Python workspace index differs from its clean repository".into());
    }
    let status = status_report(seal.clone())?;
    let head = git["headCommit"].as_str().ok_or("missing committed head")?;
    let recorded_at = clock.resolve(&seal, baseline)?;
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    let persisted = (matches!(clock, PythonWorkspaceRecordTime::Verified)
        || observed.captures_docs_links())
    .then(|| crate::index_python::check_workspace_generation(root, &expected))
    .transpose()?;
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    let verified_rows = persisted.as_ref().unwrap_or(&expected.rows);
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    ))]
    let persisted = matches!(clock, PythonWorkspaceRecordTime::IndexedWindowsVerification)
        .then(|| crate::index_python::check_held_windows_workspace_generation(root, &expected))
        .transpose()?;
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    ))]
    let verified_rows = persisted.as_ref().unwrap_or(&expected.rows);
    #[cfg(not(any(
        all(unix, feature = "python-workspace-unflagged-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-workspace-unflagged-preview"
        )
    )))]
    let verified_rows = &expected.rows;
    let verification = semctx_verify_diff::compute_verified_python_diff(
        &[],
        verified_rows,
        &observed.configuration()?,
        &[],
    )?;
    if status["verdict"] != "FRESH" || verification.report["verdict"] != "PASS" {
        return Err("unsupported recorded Python workspace verdict".into());
    }
    let input = json!({
        "before": git, "after": git, "analyzedSourceHash": fingerprint_verification_source(head, &[]),
        "verdict": verification.report["verdict"], "recordedAt": recorded_at,
    });
    if verification_state_bytes(&input.to_string())? != baseline.bytes() {
        return Err("Python workspace baseline differs from its clean verification".into());
    }
    observed.revalidate(root)?;
    let (snapshot, indexed) = read_index(root)?;
    let (final_seal, final_plane) = assess_checkpointed_index(snapshot, indexed, &expected, git)?;
    if final_seal != seal || final_plane != plane {
        return Err("Python workspace index changed during capture".into());
    }
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    if let Some(persisted) = persisted {
        if crate::index_python::check_workspace_generation_during(root, &expected, || {
            finish(&observed)
        })? != persisted
        {
            return Err("clean Python workspace index changed during capture".into());
        }
    } else {
        finish(&observed)?;
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    ))]
    if let Some(persisted) = persisted
        && crate::index_python::check_held_windows_workspace_generation(root, &expected)?
            != persisted
    {
        return Err("clean Windows Python workspace index changed during verification".into());
    }
    #[cfg(not(all(unix, feature = "python-workspace-unflagged-preview")))]
    finish(&observed)?;
    baseline.revalidate(root)?;
    semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("{error:?}"))?;
    #[cfg(unix)]
    anchor.current_workspace()?;
    Ok((
        RecordedPythonWorkspace {
            status,
            plane,
            verification,
        },
        git.clone(),
    ))
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
fn observe_recorded_dirty_python_workspace_index(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<RecordedPythonWorkspace, Failure> {
    let baseline = semctx_verification_state_native::capture_baseline(anchor.root_path())?;
    observe_dirty_python_workspace(
        anchor,
        tool_version,
        &baseline,
        PythonWorkspaceRecordTime::Indexed,
    )
    .map(|(workspace, _)| workspace)
}

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
fn observe_dirty_python_workspace(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    baseline: &semctx_verification_state_native::PriorBaseline,
    clock: PythonWorkspaceRecordTime,
) -> Result<(RecordedPythonWorkspace, Value), Failure> {
    use semctx_verification_state_native::{
        fingerprint_verification_source, verification_state_bytes,
    };
    let root = anchor.root_path();
    anchor.current_workspace()?;
    let BoundPythonGeneration {
        expected,
        observed,
        seal,
        plane,
    } = read_bound_python_generation(
        root,
        tool_version,
        crate::index_python::reconstruct_workspace_replacement,
        |_| Ok(()),
    )?;
    let git = &observed.git;
    let patch = observed
        .replacement_patch()
        .ok_or("missing workspace replacement diff")?;
    let status = status_report(seal.clone())?;
    if status["verdict"] != "DIRTY_KNOWN" {
        return Err("unsupported recorded dirty Python workspace status".into());
    }
    let rows = crate::index_python::check_workspace_generation(root, &expected)?;
    let paths = semctx_verify_diff::legacy_changed_files(patch)?;
    let health = index_health_projection(&status, &plane, HealthProducer::PythonWorkspace)?;
    crate::verify_clean::verify_partial_scope(&health, &paths)
        .ok_or("unsupported recorded dirty Python workspace coverage")?;
    let head = git["headCommit"].as_str().ok_or("missing committed head")?;
    let co_changes = crate::verify_clean::range::co_changes(root, &paths, head)
        .ok_or("cannot observe change history")?;
    let verification = semctx_verify_diff::compute_verified_python_workspace_replacement(
        patch,
        &rows,
        &observed.configuration()?,
        &co_changes,
    )?;
    if verification.report["verdict"] != "WARN" {
        return Err("unsupported recorded dirty Python workspace verdict".into());
    }
    let recorded_at = clock.resolve(&seal, baseline)?;
    let input = json!({
        "before": git, "after": git, "analyzedSourceHash": fingerprint_verification_source(head, patch),
        "verdict": verification.report["verdict"], "recordedAt": recorded_at,
    });
    if verification_state_bytes(&input.to_string())? != baseline.bytes() {
        return Err("dirty Python workspace baseline differs from its verified replacement".into());
    }
    observed.revalidate(root)?;
    if crate::index_python::check_workspace_generation(root, &expected)? != rows {
        return Err("dirty Python workspace index changed during capture".into());
    }
    baseline.revalidate(root)?;
    anchor.current_workspace()?;
    Ok((
        RecordedPythonWorkspace {
            status,
            plane,
            verification,
        },
        git.clone(),
    ))
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn observe_python_recovery_replacements(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_python_replacement_generation(
        root,
        tool_version,
        super::index_python::reconstruct_recovery_replacements,
    )
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) fn observe_python_verification_replacements(
    root: &Path,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    observe_python_replacement_generation(
        root,
        tool_version,
        super::index_python::reconstruct_verification_replacements,
    )
}

#[cfg(all(
    windows,
    feature = "native-only",
    feature = "python-index-windows-first-record-proof"
))]
pub(crate) fn observe_windows_recorded_python_replacement(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
) -> Result<PythonIndexObservation, Failure> {
    let observation = observe_python_replacement_generation(
        anchor.root_path(),
        tool_version,
        super::index_python::reconstruct_windows_dirty_recorded,
    )?;
    let patch = observation
        .inputs
        .replacement_patch()
        .ok_or("missing recorded Python patch")?;
    let verification = semctx_verify_diff::compute_verified_python_replacement(
        patch,
        &observation.rows,
        &observation.config,
        &[],
    )?;
    let time = observation.status["freshnessSeal"]["indexedAt"]
        .as_str()
        .ok_or("missing recorded index time")?;
    let input = json!({
        "before": observation.inputs.git, "after": observation.inputs.git,
        "analyzedSourceHash": observation.inputs.git["analyzedSourceHash"],
        "verdict": verification.report["verdict"], "recordedAt": time,
    });
    if verification.report["verdict"] != "WARN"
        || observation.baseline.as_deref()
            != Some(
                semctx_verification_state_native::verification_state_bytes(&input.to_string())?
                    .as_slice(),
            )
    {
        return Err("recorded Python v3 differs from its verified replacement".into());
    }
    Ok(observation)
}

#[cfg(all(
    windows,
    feature = "native-only",
    feature = "python-index-windows-first-record-proof"
))]
pub(crate) fn observe_windows_python_transition(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    tool_version: &str,
    before: &(Value, Vec<u8>),
    expected_seal: &Value,
    prior: &semctx_verification_state_native::PriorBaseline,
) -> Result<(Value, Value, Value, super::index_python::InputObservation), Failure> {
    let root = anchor.root_path();
    let BoundPythonGeneration {
        expected,
        observed,
        seal,
        plane,
    } = read_bound_python_generation(
        root,
        tool_version,
        super::index_python::reconstruct_windows_dirty_recorded,
        |git| {
            if git != &before.0 {
                return Err("Git changed during Python transition".into());
            }
            prior.revalidate(root)?;
            Ok(())
        },
    )?;
    if &seal != expected_seal || observed.replacement_patch() != Some(&before.1) {
        return Err("rebuilt Python generation differs during transition".into());
    }
    let status = status_report(seal)?;
    if status["verdict"] != "DIRTY_KNOWN" {
        return Err("expected a bound dirty Python generation".into());
    }
    prior.revalidate(root)?;
    Ok((
        expected.rows,
        observed.configuration()?,
        index_health(&status, &plane)?,
        observed,
    ))
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(
        windows,
        feature = "native-only",
        feature = "python-index-windows-first-record-proof"
    )
))]
fn observe_python_replacement_generation(
    root: &Path,
    tool_version: &str,
    reconstruct: ReconstructPython,
) -> Result<PythonIndexObservation, Failure> {
    let observation = observe_current_python_generation(root, tool_version, reconstruct)?;
    let baseline: Value = serde_json::from_slice(
        observation
            .baseline
            .as_deref()
            .ok_or("missing dirty Python verification baseline")?,
    )?;
    let git = observation
        .inputs
        .git
        .as_object()
        .ok_or("invalid Python Git evidence")?;
    if observation.status["verdict"] != "DIRTY_KNOWN"
        || git.iter().any(|(key, value)| baseline[key] != *value)
    {
        return Err("unbound dirty Python verification state".into());
    }
    Ok(observation)
}

#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
type ReconstructPython = fn(
    &Path,
    &str,
    &str,
) -> Result<
    (
        semctx_sql_index::PreparedIndex,
        super::index_python::InputObservation,
    ),
    Failure,
>;

#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
fn observe_current_python_generation(
    root: &Path,
    tool_version: &str,
    reconstruct: ReconstructPython,
) -> Result<PythonIndexObservation, Failure> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let baseline = observe_python_baseline(&root)?;
    let BoundPythonGeneration {
        expected,
        observed,
        seal,
        plane,
    } = read_bound_python_generation(&root, tool_version, reconstruct, |git| {
        if let Some(bytes) = &baseline {
            let state = valid_baseline(bytes)?;
            if state["contentStateHash"] != git["contentStateHash"]
                || state["repositoryStateHash"] != git["repositoryStateHash"]
            {
                return Err("unsupported stale Python verification baseline".into());
            }
        }
        Ok(())
    })?;
    if observe_python_baseline(&root)? != baseline {
        return Err("Python baseline changed during capture".into());
    }
    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    let semantic_input_hash = {
        use base64::Engine as _;
        let bytes = baseline
            .as_ref()
            .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes));
        let baseline = digest_canonical(&json!({
            "kind": "verification_baseline_observation_v1",
            "status": if bytes.is_some() { "valid" } else { "missing" },
            "bytes": bytes,
        }))?;
        let lifecycle = digest_canonical(&json!({
            "pointer": {"state": "missing", "diagnostics": []}, "baseline": baseline
        }))?;
        digest_canonical(&json!({
            "semanticModelHash": seal["semanticModelHash"], "lifecycleInputHash": lifecycle
        }))?
    };
    let config = observed.configuration()?;
    Ok(PythonIndexObservation {
        status: status_report(seal)?,
        plane,
        rows: expected.rows,
        config,
        #[cfg(any(
            all(unix, feature = "python-index-first-record-preview"),
            all(windows, feature = "python-index-windows-first-record-proof")
        ))]
        inputs: observed,
        #[cfg(all(unix, feature = "python-index-first-record-preview"))]
        semantic_input_hash,
        #[cfg(any(
            all(unix, feature = "python-index-first-record-preview"),
            all(windows, feature = "python-index-windows-first-record-proof")
        ))]
        baseline,
    })
}

#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
struct BoundPythonGeneration {
    expected: semctx_sql_index::PreparedIndex,
    observed: super::index_python::InputObservation,
    seal: Value,
    plane: Value,
}

#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
fn read_bound_python_generation(
    root: &Path,
    tool_version: &str,
    reconstruct: ReconstructPython,
    validate_evidence: impl FnOnce(&Value) -> Result<(), Failure>,
) -> Result<BoundPythonGeneration, Failure> {
    let (snapshot, indexed) = read_index(root)?;
    let (expected, observed) = reconstruct(root, &indexed.captured_at, tool_version)?;
    validate_evidence(&observed.git)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, &expected, &observed.git)?;
    if seal != expected.seal {
        return Err("Python index does not match the observed repository".into());
    }
    observed.revalidate(root)?;
    let (snapshot, indexed) = read_index(root)?;
    let (final_seal, final_plane) =
        assess_checkpointed_index(snapshot, indexed, &expected, &observed.git)?;
    if final_seal != seal || final_plane != plane {
        return Err("Python index changed during capture".into());
    }
    Ok(BoundPythonGeneration {
        expected,
        observed,
        seal,
        plane,
    })
}

#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
fn assess_python_prior_head(root: &Path, tool_version: &str) -> Result<(Value, Value), Failure> {
    use semctx_verification_state_native::{capture_baseline, reconstruct_clean_parent_git_state};

    let root = semctx_index_publication::canonical_repository_path(root)?;
    let prior = capture_baseline(&root)?;
    let state = valid_baseline(prior.bytes())?;
    if state["verdict"] != "PASS" {
        return Err("unsupported prior Python verification verdict".into());
    }
    let old = state["headCommit"].as_str().ok_or("missing prior HEAD")?;
    let BoundPythonGeneration { plane, .. } = read_bound_python_generation(
        &root,
        tool_version,
        super::index_python::reconstruct,
        |git| {
            let head = git["headCommit"].as_str().ok_or("missing current HEAD")?;
            if head == old
                || state["contentStateHash"] == git["contentStateHash"]
                || state["repositoryStateHash"] == git["repositoryStateHash"]
            {
                return Err("expected Python source to differ from the prior HEAD".into());
            }
            let historical = reconstruct_clean_parent_git_state(&root, head, old)?;
            if historical
                .as_object()
                .ok_or("invalid clean parent state")?
                .iter()
                .any(|(field, value)| state[field] != *value)
            {
                return Err("Python baseline does not bind the clean parent".into());
            }
            Ok(())
        },
    )?;
    if capture_baseline(&root)?.bytes() != prior.bytes() {
        return Err("Python prior baseline changed during capture".into());
    }
    Ok((stale_baseline_status(), plane))
}

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
fn observe_python_baseline(root: &Path) -> Result<Option<Vec<u8>>, Failure> {
    match semctx_verification_state_native::capture_baseline(root) {
        Ok(baseline) => Ok(Some(baseline.bytes().to_vec())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(all(
    any(unix, windows),
    feature = "python-index-preview",
    not(any(
        all(unix, feature = "python-index-first-record-preview"),
        all(windows, feature = "python-index-windows-first-record-proof")
    ))
))]
fn observe_python_baseline(root: &Path) -> Result<Option<Vec<u8>>, Failure> {
    if optional_baseline(root)?.is_some() {
        return Err("unsupported Python verification baseline".into());
    }
    Ok(None)
}

pub(crate) fn assess_markdown_relations(
    root: &Path,
    tool_version: &str,
) -> Result<(Value, Value), Failure> {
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
        crate::index_record::validate_markdown_record_baseline(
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

pub(crate) fn index_health(status: &Value, plane: &Value) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::Standard)
}

#[cfg(any(
    all(
        feature = "legacy-typescript-index-preview",
        any(target_os = "macos", target_os = "linux")
    ),
    all(
        windows,
        target_arch = "x86_64",
        feature = "typescript-v8-windows-flat-test-read-preview"
    )
))]
pub(crate) fn legacy_typescript_index_health(
    status: &Value,
    plane: &Value,
) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::LegacyTypescript)
}

#[cfg(all(
    feature = "legacy-typescript-index-preview",
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) fn legacy_typescript_root_adr_index_health(
    status: &Value,
    plane: &Value,
) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::LegacyTypescriptRootAdr)
}

#[cfg(all(
    feature = "legacy-typescript-index-preview",
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) fn legacy_typescript_single_migration_index_health(
    status: &Value,
    plane: &Value,
    path: &str,
) -> Result<Value, Failure> {
    let ledger = plane["sidecar"]["discoveryLedger"]
        .as_array()
        .ok_or("missing TypeScript and SQL discovery ledger")?;
    let mut migrations = ledger
        .iter()
        .filter(|entry| entry["scope"]["language"] == "sql");
    let migration = migrations.next().ok_or("missing SQL health candidate")?;
    if status["verdict"] != "FRESH"
        || status["canRunHighRiskControl"] != true
        || migrations.next().is_some()
        || migration["scope"]["selectedPaths"] != json!([path])
        || migration["candidateIdentity"] != format!("sql:{path}")
        || migration["selectionDecision"] != "selected"
    {
        return Err("unsupported TypeScript and SQL health scope".into());
    }
    index_health_projection(
        status,
        plane,
        HealthProducer::LegacyTypescriptSingleMigration,
    )
}

#[cfg(all(unix, feature = "typescript-python-ordinary-first-record-preview"))]
pub(crate) fn typescript_python_index_health(
    status: &Value,
    plane: &Value,
) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::RecordedTypeScriptPython)
}

#[cfg(all(unix, feature = "legacy-typescript-dirty-worktree-preview"))]
pub(crate) fn dirty_legacy_typescript_index_health(
    status: &Value,
    plane: &Value,
) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::DirtyLegacyTypescript)
}

#[cfg(all(unix, feature = "rust-index-preview"))]
pub(crate) fn rust_index_health(status: &Value, plane: &Value) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::Rust)
}

#[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
pub(crate) fn ordinary_rust_index_health(status: &Value, plane: &Value) -> Result<Value, Failure> {
    index_health_projection(status, plane, HealthProducer::RecordedRust)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HealthProducer {
    Standard,
    #[cfg(any(
        all(unix, feature = "sql-python-first-record-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-markdown-read-proof"
        )
    ))]
    MixedPython,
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
    PythonWorkspace,
    #[cfg(all(unix, feature = "rust-index-preview"))]
    Rust,
    #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
    RecordedRust,
    #[cfg(any(
        all(
            feature = "legacy-typescript-index-preview",
            any(target_os = "macos", target_os = "linux")
        ),
        all(
            windows,
            target_arch = "x86_64",
            feature = "typescript-v8-windows-flat-test-read-preview"
        )
    ))]
    LegacyTypescript,
    #[cfg(all(
        feature = "legacy-typescript-index-preview",
        any(target_os = "macos", target_os = "linux")
    ))]
    LegacyTypescriptRootAdr,
    #[cfg(all(
        feature = "legacy-typescript-index-preview",
        any(target_os = "macos", target_os = "linux")
    ))]
    LegacyTypescriptSingleMigration,
    #[cfg(all(unix, feature = "typescript-python-ordinary-first-record-preview"))]
    RecordedTypeScriptPython,
    #[cfg(all(unix, feature = "legacy-typescript-dirty-worktree-preview"))]
    DirtyLegacyTypescript,
}

fn index_health_projection(
    status: &Value,
    plane: &Value,
    producer: HealthProducer,
) -> Result<Value, Failure> {
    let (legacy_typescript, rust, workspace_python) = match producer {
        HealthProducer::Standard => (false, false, false),
        #[cfg(any(
            all(unix, feature = "sql-python-first-record-preview"),
            all(
                windows,
                target_arch = "x86_64",
                feature = "windows-python-markdown-read-proof"
            )
        ))]
        HealthProducer::MixedPython => (false, false, false),
        #[cfg(all(unix, feature = "rust-index-preview"))]
        HealthProducer::Rust => (false, true, false),
        #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
        HealthProducer::RecordedRust => (false, false, false),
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
        HealthProducer::PythonWorkspace => (false, false, true),
        #[cfg(all(
            feature = "legacy-typescript-index-preview",
            any(target_os = "macos", target_os = "linux")
        ))]
        HealthProducer::LegacyTypescriptRootAdr
        | HealthProducer::LegacyTypescriptSingleMigration => (true, false, false),
        #[cfg(any(
            all(
                feature = "legacy-typescript-index-preview",
                any(target_os = "macos", target_os = "linux")
            ),
            all(
                windows,
                target_arch = "x86_64",
                feature = "typescript-v8-windows-flat-test-read-preview"
            )
        ))]
        HealthProducer::LegacyTypescript => (true, false, false),
        #[cfg(all(unix, feature = "typescript-python-ordinary-first-record-preview"))]
        HealthProducer::RecordedTypeScriptPython => (true, false, false),
        #[cfg(all(unix, feature = "legacy-typescript-dirty-worktree-preview"))]
        HealthProducer::DirtyLegacyTypescript => (true, false, false),
    };
    #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
    let recorded_rust = producer == HealthProducer::RecordedRust;
    #[cfg(not(all(unix, feature = "rust-ordinary-record-preview")))]
    let recorded_rust = false;
    #[cfg(all(unix, feature = "legacy-typescript-dirty-worktree-preview"))]
    let dirty_typescript = producer == HealthProducer::DirtyLegacyTypescript;
    #[cfg(not(all(unix, feature = "legacy-typescript-dirty-worktree-preview")))]
    let dirty_typescript = false;
    let control_runnable = status["canRunHighRiskControl"] == true;
    if legacy_typescript {
        let fresh = status["verdict"] == "FRESH" && control_runnable;
        let closed = status["verdict"] == "UNSEALED"
            && !control_runnable
            && status["freshnessSeal"].is_null()
            && status["reasons"] == json!(["SEMANTIC_LIFECYCLE_INVALID"]);
        let admitted = if dirty_typescript {
            status["verdict"] == "DIRTY_KNOWN"
                && status["reasons"] == json!(["WORKING_TREE_DIRTY"])
                && control_runnable
        } else {
            fresh || closed
        };
        if !admitted || plane["workspace"]["diagnostics"] != json!([]) {
            return Err("unsupported legacy TypeScript index-health status".into());
        }
    }
    let closed = if control_runnable {
        None
    } else if status["verdict"] == "STALE"
        && (status["reasons"] == json!(["HEAD_MISMATCH"])
            || workspace_python
                && status["reasons"] == json!(["ANALYSIS_INPUT_MISMATCH", "WORKING_DIFF_MISMATCH"]))
    {
        Some(("CURRENT_STATE_STALE", "STALE"))
    } else if status["verdict"] == "UNSEALED"
        && status["reasons"] == json!(["SEMANTIC_LIFECYCLE_INVALID"])
    {
        Some(("CURRENT_STATE_UNSEALED", "UNSEALED"))
    } else {
        return Err("unsupported SQL freshness state".into());
    };
    let sidecar = &plane["sidecar"];
    let ledger = sidecar["discoveryLedger"]
        .as_array()
        .ok_or("missing discovery ledger")?;
    if ledger
        .iter()
        .filter(|entry| entry["selectionDecision"] == "selected")
        .any(|entry| {
            let admitted = match entry["scope"]["language"].as_str() {
                Some("sql" | "markdown") => true,
                Some("typescript") => legacy_typescript,
                Some("rust") => {
                    ((rust || recorded_rust) && entry["analysisOutcome"] == "analyzed")
                        || (recorded_rust
                            && entry["analysisOutcome"] == "unsupported"
                            && entry["analysisReasons"]
                                == json!([
                                    "RUST_CRATE_MEMBERSHIP_UNPROVEN",
                                    "RUST_EDITION_UNSUPPORTED",
                                    "RUST_NAVIGATION_DISABLED",
                                ]))
                }
                Some("python") => {
                    #[cfg(all(unix, feature = "typescript-python-ordinary-first-record-preview"))]
                    if producer == HealthProducer::RecordedTypeScriptPython {
                        return entry["analysisOutcome"] != "analyzed";
                    }
                    #[cfg(any(
                        all(unix, feature = "sql-python-first-record-preview"),
                        all(
                            windows,
                            target_arch = "x86_64",
                            feature = "windows-python-markdown-read-proof"
                        )
                    ))]
                    if producer == HealthProducer::MixedPython {
                        return entry["analysisOutcome"] != "analyzed";
                    }
                    cfg!(all(any(unix, windows), feature = "python-index-preview"))
                }
                _ => false,
            };
            !admitted
        })
    {
        return Err("unsupported index-health producer scope".into());
    }
    let batches = sidecar["factBatches"]
        .as_array()
        .ok_or("missing fact batches")?;
    let profiles = sidecar["capabilityProfiles"]
        .as_array()
        .ok_or("missing capability profiles")?;
    if rust
        && (!control_runnable
            || plane["workspace"]["diagnostics"] != json!([])
            || profiles
                .iter()
                .any(|profile| profile["negativeEvidenceEligible"] != false)
            || ledger
                .iter()
                .any(|entry| match entry["selectionDecision"].as_str() {
                    Some("selected") => {
                        entry["scope"]["language"] != "rust"
                            || entry["analysisOutcome"] != "analyzed"
                    }
                    Some("excluded") => entry["analysisOutcome"] != "not_applicable",
                    _ => true,
                }))
    {
        return Err("unsupported Rust index-health coverage scope".into());
    }
    if recorded_rust
        && (!control_runnable
            || plane["workspace"]["diagnostics"] != json!([])
            || ledger.iter().any(|entry| {
                entry["selectionDecision"] == "selected"
                    && entry["scope"]["language"] != "rust"
                    && (entry["scope"]["language"] != "markdown"
                        || entry["analysisOutcome"] != "analyzed")
            }))
    {
        return Err("unsupported recorded Rust index-health scope".into());
    }
    let ordered = legacy_typescript || rust || recorded_rust;
    #[cfg(any(
        all(unix, feature = "sql-python-first-record-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-markdown-read-proof"
        )
    ))]
    let mixed_python = producer == HealthProducer::MixedPython;
    #[cfg(not(any(
        all(unix, feature = "sql-python-first-record-preview"),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-python-markdown-read-proof"
        )
    )))]
    let mixed_python = false;
    let report_workspace = ordered || workspace_python || mixed_python;
    let mut candidates = Vec::with_capacity(ledger.len());
    let mut decisions = Vec::new();
    let mut selected_count = 0;
    let mut unsupported_count = 0;
    let mut entries: Vec<_> = ledger.iter().collect();
    if ordered {
        entries.sort_by(|left, right| {
            let identity = |entry| ledger_identity(entry);
            identity(left)
                .encode_utf16()
                .cmp(identity(right).encode_utf16())
        });
    }
    for entry in entries {
        let scope = &entry["scope"];
        if legacy_typescript
            && (scope["selectedPaths"]
                .as_array()
                .is_none_or(|paths| paths.len() != 1)
                || (entry["selectionDecision"] != "selected"
                    && (entry["selectionDecision"] != "excluded"
                        || entry["analysisOutcome"] != "not_applicable")))
        {
            return Err("unsupported legacy TypeScript discovery candidate".into());
        }
        let path = scope["selectedPaths"][0]
            .as_str()
            .ok_or("missing candidate path")?;
        candidates.push(json!({
            "candidateIdentity": entry["candidateIdentity"], "path": path,
            "language": scope["language"],
            "workspaceUnitId": if report_workspace { &scope["workspaceUnitId"] } else { &Value::Null },
            "selectionDecision": entry["selectionDecision"], "analysisOutcome": entry["analysisOutcome"],
            "selectionReasons": entry["selectionReasons"], "analysisReasons": entry["analysisReasons"],
            "producer": entry["selectedProducer"], "negativeEvidenceEligible": false,
        }));
        if entry["selectionDecision"] != "selected" {
            continue;
        }
        selected_count += 1;
        if recorded_rust && entry["analysisOutcome"] == "unsupported" {
            unsupported_count += 1;
            let sort_key = canonical_json(&json!([
                "analysis",
                path,
                entry["candidateIdentity"],
                scope
            ]))?;
            decisions.push((sort_key, json!({
                "task": "verify", "operation": "change", "factKind": "analysis",
                "requestedScopeDescriptor": path, "candidateIdentity": entry["candidateIdentity"],
                "decisionKind": "exact_subject", "scope": scope, "outcome": "INSUFFICIENT_ANALYSIS",
                "admissible": false, "normalizedAnalysisOutcome": "unsupported",
                "reasons": [{"code": "LANGUAGE_UNSUPPORTED", "details": [{
                    "coordinate": "analysisOutcome", "expected": "analyzed", "actual": "unsupported",
                }]}],
                "primaryReason": "LANGUAGE_UNSUPPORTED",
                "gates": {
                    "discoveryAndScope": "failed", "bindingAndIntegrity": "not_applicable",
                    "currentFreshness": "not_applicable", "capabilityMatch": "not_applicable",
                    "negativeCompleteness": "not_applicable", "taskRelativeAuthority": "not_applicable",
                },
            })));
            continue;
        }
        let batch = batches
            .iter()
            .find(|batch| batch["scope"] == *scope)
            .ok_or("missing selected SQL fact batch")?;
        let kinds = batch["factKinds"].as_array().ok_or("missing fact kinds")?;
        if legacy_typescript
            && (kinds.is_empty()
                || kinds
                    .iter()
                    .enumerate()
                    .any(|(index, kind)| kinds[..index].contains(kind)))
        {
            return Err("unsupported legacy TypeScript fact kinds".into());
        }
        for fact_kind in kinds {
            if legacy_typescript {
                validate_legacy_typescript_health_kind(
                    sidecar,
                    entry,
                    batch,
                    profiles,
                    fact_kind,
                    control_runnable,
                    producer,
                )?;
            }
            let negative_incomplete = "NEGATIVE_COMPLETENESS_MISSING";
            let mut reasons = vec![json!({"code": negative_incomplete, "details": [{
                "coordinate": "negativeEvidenceEligible", "expected": true, "actual": false,
            }]})];
            if let Some((code, verdict)) = closed {
                reasons.insert(
                    0,
                    json!({"code": code, "details": [{
                        "coordinate": "currentFreshness", "expected": "FRESH", "actual": verdict,
                    }]}),
                );
            }
            let sort_key =
                canonical_json(&json!([fact_kind, path, entry["candidateIdentity"], scope]))?;
            decisions.push((sort_key, json!({
                "task": "verify", "operation": "change", "factKind": fact_kind,
                "requestedScopeDescriptor": path, "candidateIdentity": entry["candidateIdentity"],
                "decisionKind": "exact_subject", "scope": scope, "outcome": "INSUFFICIENT_ANALYSIS",
                "admissible": false, "normalizedAnalysisOutcome": "analyzed",
                "reasons": reasons,
                "primaryReason": reasons[0]["code"],
                "gates": {
                    "discoveryAndScope": "passed", "bindingAndIntegrity": "passed",
                    "currentFreshness": if control_runnable { "passed" } else { "failed" }, "capabilityMatch": "passed",
                    "negativeCompleteness": "failed", "taskRelativeAuthority": "passed",
                },
            })));
        }
    }
    decisions.sort_by(|left, right| left.0.encode_utf16().cmp(right.0.encode_utf16()));
    let decisions: Vec<_> = decisions
        .into_iter()
        .map(|(_, decision)| decision)
        .collect();
    let mut evaluations = json!({"schemaVersion": 1, "decisions": decisions, "reasonSummary": []});
    let reasons = if unsupported_count > 0 {
        json!(["LANGUAGE_UNSUPPORTED", "NEGATIVE_COMPLETENESS_MISSING"])
    } else if let Some((code, _)) = closed {
        json!([code, "NEGATIVE_COMPLETENESS_MISSING"])
    } else {
        json!(["NEGATIVE_COMPLETENESS_MISSING"])
    };
    evaluations["reasonSummary"] = reasons.clone();
    evaluations["primaryReason"] = reasons[0].clone();
    let mut profiles: Vec<_> = profiles.iter().collect();
    if ordered {
        profiles.sort_by(|left, right| {
            let identity = |profile| profile_identity(profile);
            identity(left)
                .encode_utf16()
                .cmp(identity(right).encode_utf16())
        });
    }
    let capabilities: Vec<_> = profiles.into_iter().map(|profile| json!({
        "profileId": profile["profileId"], "factKind": profile["factKind"],
        "language": profile["scope"]["language"], "producer": profile["producer"],
        "completenessClaim": profile["completenessClaim"],
        "negativeEvidenceEligible": profile["negativeEvidenceEligible"], "label": profile["label"],
    })).collect();
    Ok(json!({
        "schemaVersion": 1, "kind": "index_health", "capturedAt": plane["capturedAt"],
        "binding": {"status": "valid", "sidecarDigest": plane["sidecarDigest"], "workspaceDigest": plane["workspaceDigest"]},
        "freshness": {"verdict": status["verdict"], "canRunHighRiskControl": status["canRunHighRiskControl"], "reasons": status["reasons"]},
        "coverage": {
            "status": if control_runnable && unsupported_count == 0 { "partial" } else { "insufficient" },
            "candidates": candidates.len(), "selected": selected_count, "excluded": candidates.len() - selected_count,
            "analyzed": selected_count - unsupported_count, "disabled": 0, "unsupported": unsupported_count, "failed": 0,
        },
        "candidates": candidates, "capabilities": capabilities, "workspace": plane["workspace"],
        "evaluations": evaluations, "reasonSummary": reasons,
    }))
}

fn ledger_identity(entry: &Value) -> &str {
    entry["candidateIdentity"].as_str().unwrap_or_default()
}

fn profile_identity(profile: &Value) -> &str {
    profile["profileId"].as_str().unwrap_or_default()
}

fn validate_legacy_typescript_health_kind(
    sidecar: &Value,
    entry: &Value,
    batch: &Value,
    profiles: &[Value],
    kind: &Value,
    fresh: bool,
    _producer: HealthProducer,
) -> Result<(), Failure> {
    #[cfg(all(unix, feature = "typescript-python-ordinary-first-record-preview"))]
    let mixed = _producer == HealthProducer::RecordedTypeScriptPython;
    #[cfg(not(all(unix, feature = "typescript-python-ordinary-first-record-preview")))]
    let mixed = false;
    let scope = &entry["scope"];
    let structural_python = mixed && scope["language"] == "python";
    let identity = if structural_python {
        let manifest: Value = serde_json::from_str(include_str!(
            "../../../packages/python-analyzer/package.json"
        ))?;
        json!({"identity":manifest["name"],"version":manifest["version"]})
    } else {
        json!({"identity":"@semantic-context/ts-analyzer","version":"0.1.0"})
    };
    let mut schema = json!({
        "schemaVersion": 1, "facts": ["node", "edge"], "evidence": "source-lines-v1",
    });
    if mixed {
        schema["languages"] = json!(["typescript", "python", "rust", "markdown", "sql"]);
    }
    let digest = digest_canonical(&schema)?;
    let structural_markdown = scope["language"] == "markdown";
    #[cfg(all(
        feature = "legacy-typescript-index-preview",
        any(target_os = "macos", target_os = "linux")
    ))]
    let (root_adr, structural_sql) = (
        _producer == HealthProducer::LegacyTypescriptRootAdr,
        _producer == HealthProducer::LegacyTypescriptSingleMigration && scope["language"] == "sql",
    );
    #[cfg(not(all(
        feature = "legacy-typescript-index-preview",
        any(target_os = "macos", target_os = "linux")
    )))]
    let (root_adr, structural_sql) = (false, false);
    let resolution_semantics = if structural_python {
        if !fresh
            || scope["dialectVersion"] != "<=3.12"
            || scope["workspaceUnitId"] != "workspace:."
            || batch["factKinds"] != json!(["belongs_to", "declares", "function", "module"])
        {
            return Err("unsupported first Python capability requirement".into());
        }
        "python-static-local-imports-v1"
    } else if structural_sql {
        if !fresh
            || scope.get("dialectVersion").is_some()
            || batch["factKinds"] != json!(["belongs_to", "migration"])
        {
            return Err("unsupported first SQL migration capability requirement".into());
        }
        "structural-source-v1"
    } else if structural_markdown {
        let allowed_kind = matches!(kind.as_str(), Some("belongs_to" | "document"))
            || (root_adr
                && scope["selectedPaths"] == json!(["README.md"])
                && matches!(kind.as_str(), Some("decides" | "decision")));
        if !fresh || scope.get("dialectVersion").is_some() || !allowed_kind {
            return Err("unsupported legacy Markdown capability requirement".into());
        }
        "structural-source-v1"
    } else {
        if scope["language"] != "typescript"
            || scope["dialectVersion"] != "5.9.3"
            || !matches!(
                kind.as_str(),
                Some(
                    "module"
                        | "test"
                        | "function"
                        | "class"
                        | "interface"
                        | "type"
                        | "enum"
                        | "migration"
                        | "capability"
                        | "invariant"
                        | "contract"
                        | "risk"
                        | "bounded_context"
                        | "belongs_to"
                        | "declares"
                        | "imports"
                        | "calls"
                        | "tested_by"
                        | "covers"
                        | "implements_capability"
                        | "constrained_by"
                        | "related_to"
                )
            )
        {
            return Err("unsupported legacy TypeScript capability requirement".into());
        }
        "typescript-static-v1"
    };
    if entry["selectedProducer"] != identity
        || batch["producer"] != identity
        || entry["analysisOutcome"] != "analyzed"
        || entry["analysisReasons"] != json!([])
        || batch["factSchemaDigest"] != digest
        || batch["evidenceContract"] != "source-lines-v1"
        || batch["producerConfigurationDigest"] != sidecar["producerConfigurationDigest"]
    {
        return Err("unsupported legacy TypeScript capability requirement".into());
    }
    let ids = batch["capabilityProfileIds"]
        .as_array()
        .ok_or("missing TypeScript capability profile IDs")?;
    let mut matching = profiles
        .iter()
        .filter(|profile| profile["factKind"] == *kind && ids.contains(&profile["profileId"]));
    let profile = matching
        .next()
        .ok_or("missing TypeScript capability profile")?;
    if matching.next().is_some()
        || profile["scope"] != *scope
        || profile["producer"] != identity
        || profile["producerConfigurationDigest"] != sidecar["producerConfigurationDigest"]
        || profile["factSchemaDigest"] != digest
        || profile["evidenceContract"] != "source-lines-v1"
        || profile["resolutionSemantics"] != resolution_semantics
        || ((structural_markdown || structural_sql || structural_python)
            && profile["label"] != "structural")
        || profile["soundnessClaim"] != "best-effort-static"
        || profile["completenessClaim"] != "producer-declared"
        || profile["negativeEvidenceEligible"] != false
    {
        return Err("unsupported legacy TypeScript capability profile".into());
    }
    Ok(())
}
