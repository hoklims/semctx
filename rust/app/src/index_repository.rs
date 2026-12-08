use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use semctx_cli_args::parse_args;
use semctx_config_projection::{ConfigProjection, project_config};
use semctx_index_publication::{
    ObservedInputs, canonical_repository_path, capture_index_git_state,
    capture_index_git_state_during_publication, prepare_control_publication,
    prepare_plane_a_with_head,
};
use semctx_index_write::{
    FirstIndexWorkspace, IndexSnapshot, SCHEMA_VERSION, capture_store_generation,
};
use semctx_typescript_index::{capture_native_analysis_inputs, extract_native_analysis};
use serde_json::{Value, json};

use crate::semantic_slice::indexing::IndexingSemantics;

mod attestations;
mod health;
mod record;
mod status;
mod verify;

pub(crate) use health::{mcp_report as mcp_health, run as run_health};
pub(crate) use status::mcp_report as mcp_status;
pub(crate) use status::run as run_status;
pub(crate) use verify::{mcp_report as mcp_verify, run as run_verify};

type Failure = Box<dyn std::error::Error>;

#[derive(Debug)]
struct CodedFailure {
    code: &'static str,
    message: String,
}

impl std::fmt::Display for CodedFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for CodedFailure {}

fn coded(code: &'static str, error: impl std::fmt::Display) -> Failure {
    Box::new(CodedFailure {
        code,
        message: error.to_string(),
    })
}
const EXTRACTOR_TIMEOUT: Duration = Duration::from_secs(300);
const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|value| value.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&tokens);
    if args.positionals() != ["index"] {
        return None;
    }
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "workers" | "record"))
        || args.flags().iter().any(|(name, value)| {
            *name == "record" && !matches!(value, semctx_cli_args::FlagValue::Present)
        })
    {
        return None;
    }
    let workers = match args.flag_string("workers") {
        None | Some("auto") => json!("auto"),
        Some(value) => match value.parse::<u8>() {
            Ok(value @ 1..=8) => json!(value),
            _ => {
                return Some(failure(
                    "INVALID_TASK_INPUT",
                    "workers must be 'auto' or an integer from 1 through 8",
                ));
            }
        },
    };
    let root = args
        .flag_string("root")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if args.flag_bool("record") {
        return Some(record::recover(&root, workers, args.flag_bool("json")));
    }
    Some(match index(&root, workers) {
        Ok((payload, stale_baseline)) => crate::index_record::Outcome::Indexed {
            payload,
            json: args.flag_bool("json"),
            stale_baseline,
            default_base: crate::index_record::default_branch_base(&root)
                .unwrap_or_else(|| "main".into()),
        }
        .write(),
        Err(error) => failure(
            error
                .downcast_ref::<CodedFailure>()
                .map_or("STORE_ERROR", |error| error.code),
            &error.to_string(),
        ),
    })
}

fn failure(code: &str, message: &str) -> i32 {
    eprintln!("ERROR [{code}] {message}");
    1
}

fn load_config(root: &Path) -> Result<Value, Failure> {
    let source =
        crate::cli_readiness_refusal::read_config(&root.join(".semctx")).map_err(|error| {
            coded(
                if error.kind() == std::io::ErrorKind::NotFound {
                    "CONFIG_NOT_FOUND"
                } else {
                    "CONFIG_INVALID"
                },
                error,
            )
        })?;
    let ConfigProjection::Parsed(config) = project_config(&source) else {
        return Err(coded(
            "CONFIG_INVALID",
            "config.json failed schema validation",
        ));
    };
    let mut config = config.into_json();
    config["repositoryRoot"] = json!(root);
    Ok(config)
}

fn extractor() -> Result<Command, Failure> {
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or("cannot locate the TypeScript indexer")?;
    Ok(Command::new(directory.join(format!(
        "semctx-typescript-indexer{}",
        std::env::consts::EXE_SUFFIX
    ))))
}

fn index(root: &Path, workers: Value) -> Result<(Value, bool), Failure> {
    let root = canonical_repository_path(root)?;
    let anchor = FirstIndexWorkspace::from_root(&root)?;
    let config = load_config(&root)?;
    let database = root.join(".semctx/semctx.db");
    let generation = match std::fs::symlink_metadata(&database) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
        Ok(_) => Some(capture_store_generation(&database)?),
    };
    let qualified = config["version"] == 2 && config["selectionMode"] == "qualified-static-v1";
    let generation = if qualified {
        if generation.is_none() {
            anchor.publish_pristine_if(|| Ok(()))?;
        }
        let current = capture_store_generation(&database)?;
        anchor.mark_qualified_build_incomplete_if(&current, || Ok(()))?;
        Some(capture_store_generation(&database)?)
    } else {
        generation
    };
    let semantics =
        IndexingSemantics::read(&root).map_err(|error| coded("CONFIG_INVALID", error))?;
    let git = capture_index_git_state(&root).map_err(|error| coded("GIT_ERROR", error))?;
    let attestation_hash = attestations::set_hash(
        generation
            .as_ref()
            .and_then(|generation| generation.metadata().get("control_attestation_index_v1"))
            .map(String::as_str),
    )?;
    let request =
        json!({"schemaVersion": 1, "operation": "capture", "config": config, "workers": workers});
    let captured = capture_native_analysis_inputs(&mut extractor()?, &request, EXTRACTOR_TIMEOUT)
        .map_err(|error| coded("INVALID_TASK_INPUT", error))?;
    let analysis = extract_native_analysis(&mut extractor()?, &captured.request, EXTRACTOR_TIMEOUT)
        .map_err(|error| coded("INVALID_TASK_INPUT", error))?;
    let captured_at = time::OffsetDateTime::now_utc().format(ISO_MILLISECONDS)?;
    let plane = prepare_plane_a_with_head(
        &analysis.rows,
        &analysis.sidecar,
        &analysis.workspace,
        &json!(analysis.references),
        &captured_at,
        git.head_commit.as_deref(),
    )
    .map_err(|error| coded("INVALID_TASK_INPUT", error))?;
    let repository_identity = analysis.workspace["repositoryId"]
        .as_str()
        .ok_or("missing repository identity")?;
    let control = prepare_control_publication(
        repository_identity,
        captured_at,
        ObservedInputs {
            repository_root: root
                .to_str()
                .ok_or("invalid repository root")?
                .replace('\\', "/"),
            head_commit: git.head_commit.clone(),
            repository_graph_hash: plane.graph_hash,
            semantic_model_hash: semantics.model_hash.clone(),
            analysis_input_hash: captured.input_hash.clone(),
            working_diff_hash: git.working_diff_hash.clone(),
            plane_a_index_snapshot_hash: plane.snapshot_hash,
            store_schema_version: SCHEMA_VERSION.parse()?,
            tool_version: crate::index_read::tool_version().ok_or("missing tool version")?,
        },
        attestation_hash,
        &git.tracked_patch,
    )
    .map_err(|error| format!("invalid control publication: {error:?}"))?;
    let mut metadata = plane.metadata;
    metadata.extend(control.metadata);
    if qualified {
        metadata.insert("qualified_analysis_build_v1".into(), "complete".into());
    }
    let mut snapshot = analysis.rows.clone();
    snapshot["metadata"] = json!(metadata);
    let snapshot: IndexSnapshot = serde_json::from_value(snapshot)?;
    let validate = |stage: Option<&Path>| -> Result<(), Failure> {
        let current =
            capture_native_analysis_inputs(&mut extractor()?, &request, EXTRACTOR_TIMEOUT)
                .map_err(|error| coded("GIT_ERROR", error))?;
        if current.input_hash != captured.input_hash
            || current.request["discovery"]["candidates"]
                != captured.request["discovery"]["candidates"]
        {
            return Err(coded(
                "GIT_ERROR",
                "analysis inputs changed while the index was being built",
            ));
        }
        let checked =
            extract_native_analysis(&mut extractor()?, &current.request, EXTRACTOR_TIMEOUT)
                .map_err(|error| coded("GIT_ERROR", error))?;
        if checked.workspace != analysis.workspace {
            return Err(coded(
                "GIT_ERROR",
                "workspace projection changed while the index was being built",
            ));
        }
        semantics
            .require_current(&root)
            .map_err(|error| coded("GIT_ERROR", error))?;
        if load_config(&root)? != config {
            return Err(coded(
                "GIT_ERROR",
                "configuration changed while the index was being built",
            ));
        }
        let current_git = match stage {
            Some(stage) => capture_index_git_state_during_publication(&root, stage),
            None => capture_index_git_state(&root),
        }
        .map_err(|error| coded("GIT_ERROR", error))?;
        if current_git != git {
            return Err(coded(
                "GIT_ERROR",
                "Git inputs changed while the index was being built",
            ));
        }
        Ok(())
    };
    match generation {
        Some(generation) => {
            anchor.replace_existing_if(&generation, &snapshot, || validate(None))?
        }
        None => anchor.publish_first_if(&snapshot, |stage| validate(Some(stage)))?,
    }
    let payload = payload(
        &analysis.rows,
        &analysis.references,
        &control.seal,
        &analysis.parallelism,
    )?;
    Ok((payload, semantics.stale_baseline))
}

fn counts(items: &[Value]) -> Result<BTreeMap<String, usize>, Failure> {
    let mut counts = BTreeMap::new();
    for item in items {
        *counts
            .entry(
                item["kind"]
                    .as_str()
                    .ok_or("missing indexed kind")?
                    .to_owned(),
            )
            .or_default() += 1;
    }
    Ok(counts)
}

fn payload(
    rows: &Value,
    references: &[Value],
    seal: &Value,
    parallelism: &Value,
) -> Result<Value, Failure> {
    let nodes = rows["graph"]["nodes"]
        .as_array()
        .ok_or("missing indexed nodes")?;
    let edges = rows["graph"]["edges"]
        .as_array()
        .ok_or("missing indexed edges")?;
    let evidence = rows["evidence"]
        .as_array()
        .ok_or("missing indexed evidence")?;
    let claims = rows["claims"].as_array().ok_or("missing indexed claims")?;
    Ok(json!({
        "indexed": true, "nodes": nodes.len(), "edges": edges.len(), "evidence": evidence.len(), "claims": claims.len(),
        "nodeKinds": counts(nodes)?, "claimKinds": counts(claims)?, "unresolvedReferences": references,
        "freshnessSeal": seal, "parallelism": parallelism,
    }))
}
