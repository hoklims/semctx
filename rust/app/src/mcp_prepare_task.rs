use crate::{cli_readiness_refusal::read_config, task_create::extract_raw_task};
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use semctx_context_pack::{
    build_python_context_pack, build_sql_context_pack, build_typescript_context_pack,
};
use semctx_index_snapshot::{
    ReadinessError, checkpointed_database_path, decode_index_fact_rows, decode_sql_fact_rows,
};
use semctx_index_write::{
    capture_context_pack_inputs, capture_nonempty_index_generation, save_index_context_pack,
    save_index_task_frame,
};
use serde_json::{Value, json};
use std::path::Path;

const TIMESTAMP: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) enum PrepareError {
    ConfigNotFound,
    ConfigInvalid,
    RepoNotIndexed,
    Unsupported,
    Internal,
}

impl From<ReadinessError> for PrepareError {
    fn from(error: ReadinessError) -> Self {
        match error {
            ReadinessError::ConfigNotFound => Self::ConfigNotFound,
            ReadinessError::ConfigInvalid => Self::ConfigInvalid,
            ReadinessError::RepoNotIndexed => Self::RepoNotIndexed,
            ReadinessError::ActiveSidecars => Self::Unsupported,
            _ => Self::Internal,
        }
    }
}

pub(crate) fn prepare(root: &Path, task: &str, mode: Option<&str>) -> Result<Value, PrepareError> {
    let database = checkpointed_database_path(root)?;
    let generation = capture_nonempty_index_generation(&database)
        .map_err(|_| PrepareError::Unsupported)?
        .ok_or(PrepareError::RepoNotIndexed)?;
    let workspace = root.join(".semctx");
    let source = read_config(&workspace).map_err(|_| PrepareError::Internal)?;
    let ConfigProjection::Parsed(config) = project_config(&source) else {
        return Err(PrepareError::Unsupported);
    };
    let version = config.version();
    let config = config.into_json();
    if config["semanticProvider"] != "none"
        || version == ConfigVersion::V2
            && (config["selectionMode"] != "globs-v1"
                || config.get("analysisProfile").is_some()
                || !cfg!(feature = "native-analysis-preview")
                    && config["languages"]["python"] != "on")
    {
        return Err(PrepareError::Unsupported);
    }
    let now = time::OffsetDateTime::now_utc()
        .format(TIMESTAMP)
        .map_err(|_| PrepareError::Internal)?;
    let existing = || {
        let rows = generation
            .raw_repository_rows()
            .map_err(|_| PrepareError::Internal)?;
        let declaration_graph = version == ConfigVersion::V2
            || rows.nodes.iter().any(|node| node["kind"] == "function");
        let decoded = if declaration_graph {
            decode_index_fact_rows(rows.nodes, rows.edges, rows.evidence, rows.claims)
        } else {
            decode_sql_fact_rows(rows.nodes, rows.edges, rows.evidence, rows.claims)
        };
        let (facts, mixed) = match decoded {
            Ok(facts) => {
                #[cfg(feature = "native-analysis-preview")]
                if declaration_graph {
                    crate::context_prepare::require_replayed_facts(root, &generation, &facts)
                        .ok_or(PrepareError::Unsupported)?;
                }
                (facts, false)
            }
            #[cfg(feature = "native-analysis-preview")]
            Err(_) if declaration_graph && version == ConfigVersion::V1 => (
                crate::context_prepare::mixed_facts(root, &generation)
                    .ok_or(PrepareError::Unsupported)?,
                true,
            ),
            Err(_) => return Err(PrepareError::Unsupported),
        };
        let invariants = facts["graph"]["nodes"]
            .as_array()
            .ok_or(PrepareError::Internal)?
            .iter()
            .filter(|node| node["kind"] == "invariant")
            .filter_map(|node| node["name"].as_str())
            .collect::<Vec<_>>();
        let frame = extract_raw_task(task, mode, &invariants, &now);
        let pack = if mixed {
            Some(
                semctx_context_pack::build_mixed_context_pack(&facts, &frame, &now)
                    .map_err(|_| PrepareError::Unsupported)?,
            )
        } else if declaration_graph {
            let build = match version {
                ConfigVersion::V1 => build_typescript_context_pack,
                ConfigVersion::V2 => build_python_context_pack,
            };
            Some(build(&facts, &frame, &now, "none").map_err(|_| PrepareError::Unsupported)?)
        } else {
            None
        };
        Ok::<_, PrepareError>((frame, pack, Some(facts)))
    };
    #[cfg(feature = "native-analysis-preview")]
    let (frame, declaration_pack, sql_facts) = if version == ConfigVersion::V2 {
        let (frame, pack) =
            crate::context_prepare::v2_context(root, &generation, &config, &now, |names| {
                extract_raw_task(task, mode, names, &now)
            })
            .ok_or(PrepareError::Unsupported)?;
        (frame, Some(pack), None)
    } else {
        existing()?
    };
    #[cfg(not(feature = "native-analysis-preview"))]
    let (frame, declaration_pack, sql_facts) = existing()?;
    let task_id = frame["id"].as_str().ok_or(PrepareError::Internal)?;
    if read_config(&workspace).map_err(|_| PrepareError::Internal)? != source {
        return Err(PrepareError::Internal);
    }
    save_index_task_frame(&database, &generation, &frame).map_err(|_| PrepareError::Internal)?;
    let inputs = capture_context_pack_inputs(&database, Some(task_id))
        .map_err(|_| PrepareError::Internal)?
        .ok_or(PrepareError::Internal)?;
    if !inputs.matches_generation(&generation) || inputs.task_frame() != &frame {
        return Err(PrepareError::Internal);
    }
    let pack = match declaration_pack {
        Some(pack) => pack,
        None => build_sql_context_pack(
            &sql_facts.ok_or(PrepareError::Internal)?,
            inputs.task_frame(),
            &now,
            "none",
        )
        .map_err(|_| PrepareError::Internal)?,
    };
    if read_config(&workspace).map_err(|_| PrepareError::Internal)? != source {
        return Err(PrepareError::Internal);
    }
    save_index_context_pack(&database, &inputs, &pack).map_err(|_| PrepareError::Internal)?;
    Ok(json!({"taskFrame": frame, "contextPack": pack}))
}
