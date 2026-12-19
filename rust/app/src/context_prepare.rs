use crate::{cli_readiness_refusal::read_config, context_artifacts, index_v2_shared, readiness};
use semctx_cli_args::parse_args;
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use semctx_context_pack::{
    build_python_context_pack, build_sql_context_pack, build_typescript_context_pack,
    render_context_console, render_context_pack,
};
use semctx_index_snapshot::{
    checkpointed_database_path, decode_index_fact_rows, decode_sql_fact_rows,
};
use semctx_index_write::{capture_context_pack_inputs, save_index_context_pack};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

#[cfg(feature = "native-analysis-preview")]
pub(crate) fn require_replayed_facts(
    root: &Path,
    generation: &semctx_index_write::IndexGeneration,
    facts: &Value,
) -> Option<()> {
    let replay = crate::index_repository::health::task_graph(root, generation)?;
    (replay.facts == *facts).then_some(())
}

#[cfg(feature = "native-analysis-preview")]
pub(crate) fn mixed_facts(
    root: &Path,
    generation: &semctx_index_write::IndexGeneration,
) -> Option<Value> {
    let rows = crate::index_repository::health::task_graph(root, generation)?.facts;
    let nodes = rows["graph"]["nodes"].as_array()?;
    if !nodes.iter().any(|n| n["kind"] == "function")
        || !nodes
            .iter()
            .any(|n| matches!(n["kind"].as_str(), Some("document" | "migration")))
    {
        return None;
    }
    Some(rows)
}

#[cfg(feature = "native-analysis-preview")]
pub(crate) fn v2_context(
    root: &Path,
    generation: &semctx_index_write::IndexGeneration,
    config: &Value,
    now: &str,
    frame: impl FnOnce(&[&str]) -> Value,
) -> Option<(Value, Value)> {
    if config["version"] != 2
        || config["semanticProvider"] != "none"
        || config["selectionMode"] != "globs-v1"
        || config.get("analysisProfile").is_some()
    {
        return None;
    }
    let graph = crate::index_repository::health::task_graph(root, generation)?;
    let facts = &graph.facts;
    let languages = config["languages"].as_object()?;
    let allow_implicit_python = graph.python_declarations_only
        && config["languages"]["python"] == "on"
        && languages
            .iter()
            .all(|(name, state)| name == "python" || state == "off");
    let names = facts["graph"]["nodes"]
        .as_array()?
        .iter()
        .filter(|n| n["kind"] == "invariant")
        .filter_map(|n| n["name"].as_str())
        .collect::<Vec<_>>();
    let frame = frame(&names);
    let pack = semctx_context_pack::build_targeted_context_pack(
        facts,
        &frame,
        now,
        &graph.analyzed,
        allow_implicit_python,
    )
    .ok()?;
    // Check renderability before either entry point can store a task.
    render_context_pack(&pack).ok()?;
    Some((frame, pack))
}

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let task_id = match args.positionals() {
        ["context", "prepare"] => None,
        ["context", "prepare", id] => Some(*id),
        _ => return None,
    };
    if !args.duplicate_flags().is_empty()
        || args
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "json" | "root"))
    {
        return None;
    }
    let root_flag = args.flag_string("root");
    let display_root = Path::new(match root_flag {
        Some(root) if !root.is_empty() && !root.starts_with('-') => root,
        None => ".",
        _ => return None,
    });
    if !readiness::ordinary_path(display_root) {
        return None;
    }
    let requested_root = std::path::absolute(display_root).ok()?;
    let root = requested_root.canonicalize().ok()?;
    let workspace = root.join(".semctx");
    let database = checkpointed_database_path(&root).ok()?;
    let source = read_config(&workspace).ok()?;
    let ConfigProjection::Parsed(config) = project_config(&source) else {
        return None;
    };
    let config_version = config.version();
    let config = config.into_json();
    if config["semanticProvider"] != "none"
        || config_version == ConfigVersion::V2
            && (config["selectionMode"] != "globs-v1"
                || config.get("analysisProfile").is_some()
                || !cfg!(feature = "native-analysis-preview")
                    && config["languages"]["python"] != "on")
    {
        return None;
    }
    let Some(inputs) = capture_context_pack_inputs(&database, task_id).ok()? else {
        if let Some(task_id) = task_id {
            return Some(report_error(
                "TASK_NOT_FOUND",
                &format!("no task frame with id {task_id}"),
                Some(&json!({"taskId": task_id})),
            ));
        }
        return Some(report_error(
            "TASK_NOT_FOUND",
            "no task frames exist; run 'semctx task create' first",
            None,
        ));
    };
    let now = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let existing = || {
        let rows = inputs.raw_repository_rows().ok()?;
        let pack = if config_version == ConfigVersion::V2
            || rows
                .nodes
                .iter()
                .any(|node| node.get("kind").is_some_and(|kind| kind == "function"))
        {
            let decoded =
                decode_index_fact_rows(rows.nodes, rows.edges, rows.evidence, rows.claims);
            #[cfg(feature = "native-analysis-preview")]
            let generation = semctx_index_write::capture_index_generation(&database).ok()?;
            #[cfg(feature = "native-analysis-preview")]
            if !inputs.matches_generation(&generation) {
                return None;
            }
            match decoded {
                Ok(facts) => {
                    #[cfg(feature = "native-analysis-preview")]
                    require_replayed_facts(&root, &generation, &facts)?;
                    let build = match config_version {
                        ConfigVersion::V1 => build_typescript_context_pack,
                        ConfigVersion::V2 => build_python_context_pack,
                    };
                    build(&facts, inputs.task_frame(), &now, "none")
                }
                #[cfg(feature = "native-analysis-preview")]
                Err(_) if config_version == ConfigVersion::V1 => {
                    let facts = mixed_facts(&root, &generation)?;
                    semctx_context_pack::build_mixed_context_pack(&facts, inputs.task_frame(), &now)
                }
                Err(_) => return None,
            }
        } else {
            let facts =
                decode_sql_fact_rows(rows.nodes, rows.edges, rows.evidence, rows.claims).ok()?;
            build_sql_context_pack(&facts, inputs.task_frame(), &now, "none")
        }
        .ok()?;
        Some(pack)
    };
    #[cfg(feature = "native-analysis-preview")]
    let pack = if config_version == ConfigVersion::V2 {
        let generation = semctx_index_write::capture_index_generation(&database).ok()?;
        if !inputs.matches_generation(&generation) {
            return None;
        }
        v2_context(&root, &generation, &config, &now, |_| {
            inputs.task_frame().clone()
        })?
        .1
    } else {
        existing()?
    };
    #[cfg(not(feature = "native-analysis-preview"))]
    let pack = existing()?;
    let output = render_context_pack(&pack).ok()?;
    let console = if args.flag_bool("json") {
        None
    } else {
        let display_root = match root_flag {
            Some(_) => display_root
                .components()
                .filter(|component| *component != Component::CurDir)
                .collect::<PathBuf>(),
            None => std::env::current_dir().ok()?,
        };
        let json_path = display_root
            .join(".semctx")
            .join("context-packs")
            .join(format!("{}.json", output.file_stem));
        Some(
            render_context_console(
                &pack,
                &output.file_stem,
                json_path.to_str()?,
                index_v2_shared::color_enabled(),
            )
            .ok()?,
        )
    };
    if requested_root.canonicalize().ok()? != root
        || checkpointed_database_path(&root).ok()? != database
        || read_config(&workspace).ok()? != source
    {
        return None;
    }

    if let Err(error) = save_index_context_pack(&database, &inputs, &pack) {
        return Some(report_error(
            "STORE_ERROR",
            &format!("could not save context pack: {error}"),
            None,
        ));
    }
    if let Err(error) =
        context_artifacts::publish(&root, &output.file_stem, &output.json, &output.markdown)
    {
        return Some(match error {
            context_artifacts::PublicationError::Linked(path) => {
                let path = path
                    .strip_prefix(&root)
                    .map_or_else(|_| path.clone(), |relative| requested_root.join(relative));
                report_error(
                    "CONFIG_INVALID",
                    "linked .semctx entries are unsupported",
                    Some(&json!({"path": path})),
                )
            }
            context_artifacts::PublicationError::Io(error) => {
                report_error("IO_ERROR", &error.to_string(), None)
            }
        });
    }
    print!("{}", console.as_ref().unwrap_or(&output.json));
    Some(0)
}

fn report_error(code: &str, message: &str, details: Option<&Value>) -> i32 {
    let color = index_v2_shared::color_enabled();
    eprintln!(
        "{} [{code}] {message}",
        index_v2_shared::paint("ERROR", 31, color)
    );
    if let Some(details) = details {
        println!(
            "{}",
            index_v2_shared::paint(&format!("{details:#}"), 2, color)
        );
    }
    1
}
