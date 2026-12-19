use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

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
use serde_json::{Value, json};

use crate::semantic_slice::indexing::IndexingSemantics;

mod attestations;
mod backend;
#[cfg(feature = "native-analysis-preview")]
mod runtime_files;
pub(crate) use backend::has_extractor;

#[cfg(feature = "native-analysis-preview")]
pub(crate) fn inspect_private_analysis() -> Result<(), Failure> {
    use std::io::{BufWriter, Read, Write};
    const LIMIT: u64 = 32 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err("preview input exceeds limit".into());
    }
    let response = backend::pinned()?.serve(&serde_json::from_slice(&bytes)?)?;
    let mut target = BufWriter::new(std::io::stdout().lock());
    serde_json::to_writer(&mut target, &response)?;
    target.flush()?;
    Ok(())
}
#[cfg(feature = "native-analysis-preview")]
mod authored_sql;
pub(crate) mod health;
mod record;
pub(crate) mod status;
pub(crate) mod verify;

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

pub(crate) fn error_code(error: &Failure) -> &'static str {
    error
        .downcast_ref::<CodedFailure>()
        .map_or("STORE_ERROR", |coded| coded.code)
}

pub(crate) struct SetupIndexOutcome {
    pub(crate) payload: Value,
    pub(crate) selected_files: Value,
    pub(crate) selection: Value,
    pub(crate) scope: Value,
}

fn coded(code: &'static str, error: impl std::fmt::Display) -> Failure {
    Box::new(CodedFailure {
        code,
        message: error.to_string(),
    })
}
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
        || args.flags().iter().any(|(name, _)| {
            !(matches!(*name, "root" | "json" | "workers" | "record")
                || cfg!(feature = "native-analysis-preview") && *name == "allow-partial")
        })
        || args.flags().iter().any(|(name, value)| {
            matches!(*name, "record" | "allow-partial")
                && !matches!(value, semctx_cli_args::FlagValue::Present)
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
    #[cfg(feature = "native-analysis-preview")]
    if args.flag_bool("allow-partial") {
        if args.flag_bool("record") || !args.flag_bool("json") {
            return Some(failure(
                "INVALID_TASK_INPUT",
                "partial indexing requires --json and cannot record verification",
            ));
        }
        return Some(match build_index(&root, workers, IndexMode::Navigation) {
            Ok((payload, _, _, _)) => {
                println!("{payload}");
                0
            }
            Err(error) => failure("INVALID_TASK_INPUT", &error.to_string()),
        });
    }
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

#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) fn load_config_json(root: &Path) -> Option<Value> {
    load_config(root).ok()
}

/// Fast-path guard so legacy v1 SQL/Markdown readers skip full Git
/// observations when the repository is configured for config version 2.
#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) fn is_v2_config(root: &Path) -> bool {
    load_config_json(root).is_some_and(|config| config["version"] == 2)
}

// The ordinary SQL and Markdown readers call project_workspace_config,
// which requires v1. Avoid their full Git observations on ordinary v2 reads.
// The general reader still obtains its own canonical root, config and seal.
#[cfg(feature = "native-analysis-preview")]
pub(crate) fn ordinary_v2_globs(root: &Path) -> bool {
    !cfg!(any(
        feature = "python-index-preview",
        feature = "sql-python-first-record-preview",
        feature = "windows-python-markdown-read-proof"
    )) && load_config_json(root).is_some_and(|config| {
        config["version"] == 2
            && config["selectionMode"] == "globs-v1"
            && config.get("analysisProfile").is_none()
    })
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

fn fallback_language(rel_path: &str) -> &'static str {
    match rel_path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("ts" | "tsx" | "mts" | "cts") => "typescript",
        Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
        Some("py") => "python",
        Some("rs") => "rust",
        Some("md" | "mdx") => "markdown",
        Some("sql") => "sql",
        _ => "unknown",
    }
}

fn fill_missing_languages(items: Option<&mut Vec<Value>>) {
    if let Some(items) = items {
        for item in items {
            if item.get("language").is_none_or(Value::is_null)
                && let Some(path) = item["relPath"].as_str().map(str::to_owned)
            {
                item["language"] = json!(fallback_language(&path));
            }
        }
    }
}

pub(crate) fn index_for_setup(root: &Path, workers: Value) -> Result<SetupIndexOutcome, Failure> {
    let (payload, _stale, config, mut discovery) = index_with_discovery(root, workers)?;
    fill_missing_languages(discovery["files"].as_array_mut());
    fill_missing_languages(discovery["candidates"].as_array_mut());
    let selection_config: semctx_setup_selection::SetupSelectionConfig =
        serde_json::from_value(config.clone())?;
    let discovery_observation: semctx_setup_selection::DiscoveryObservation =
        serde_json::from_value(discovery)?;
    let summary = semctx_setup_selection::summarize_setup_selection(
        &selection_config,
        &discovery_observation,
    );
    let mode = if config["version"] == 2 {
        config["selectionMode"]
            .as_str()
            .unwrap_or("globs-v1")
            .to_owned()
    } else {
        "legacy-v1".to_owned()
    };
    let selection = json!({
        "configVersion": config["version"],
        "mode": mode,
        "selectedByLanguage": summary["selectedByLanguage"],
        "excluded": summary["excluded"],
        "disabled": summary["disabled"],
        "unsupported": summary["unsupported"],
        "failed": summary["failed"],
    });
    Ok(SetupIndexOutcome {
        payload,
        selected_files: summary["selectedFiles"].clone(),
        selection,
        scope: summary["scope"].clone(),
    })
}

fn index(root: &Path, workers: Value) -> Result<(Value, bool), Failure> {
    let (payload, stale, _config, _discovery) = index_with_discovery(root, workers)?;
    Ok((payload, stale))
}

fn index_with_discovery(
    root: &Path,
    workers: Value,
) -> Result<(Value, bool, Value, Value), Failure> {
    build_index(root, workers, IndexMode::Ordinary)
}

#[derive(PartialEq)]
enum IndexMode {
    Ordinary,
    Navigation,
    Record,
}

#[cfg(feature = "native-analysis-preview")]
fn recordable_compiler_scopes(sidecar: &Value) -> bool {
    // Successful extraction and an admitted verification capability are
    // different. Structural JS and NodeNext observations may inform navigation
    // but cannot establish a verification baseline, even on an empty diff.
    let Some(profiles) = sidecar["capabilityProfiles"].as_array() else {
        return false;
    };
    let mut admitted = BTreeMap::new();
    for profile in profiles {
        let scope = &profile["scope"];
        let resolution = match scope["language"].as_str() {
            Some("typescript") => "typescript-static-r0-v1",
            Some("javascript") => "javascript-static-r0-v1",
            _ => continue,
        };
        let Some(key) = scope["selectedPathSetDigest"].as_str() else {
            return false;
        };
        if profile["completenessClaim"] != "producer-declared"
            || profile["resolutionSemantics"] != resolution
            || profile["producer"].is_null()
        {
            return false;
        }
        let value = (scope, &profile["producer"]);
        if admitted
            .insert(key, value)
            .is_some_and(|prev| prev != value)
        {
            return false;
        }
    }
    sidecar["discoveryLedger"]
        .as_array()
        .is_some_and(|entries| {
            entries
                .iter()
                .filter(|e| e["selectionDecision"] == "selected")
                .all(|entry| {
                    let scope = &entry["scope"];
                    !matches!(
                        scope["language"].as_str(),
                        Some("javascript" | "typescript")
                    ) || scope["selectedPathSetDigest"]
                        .as_str()
                        .and_then(|k| admitted.get(k))
                        == Some(&(scope, &entry["selectedProducer"]))
                })
        })
}

#[cfg(feature = "native-analysis-preview")]
fn non_recordable_compiler_paths(sidecar: &Value) -> Vec<String> {
    let mut admitted = BTreeMap::new();
    let Some(profiles) = sidecar["capabilityProfiles"].as_array() else {
        return Vec::new();
    };
    for profile in profiles {
        let scope = &profile["scope"];
        let resolution = match scope["language"].as_str() {
            Some("typescript") => "typescript-static-r0-v1",
            Some("javascript") => "javascript-static-r0-v1",
            _ => continue,
        };
        let Some(key) = scope["selectedPathSetDigest"].as_str() else {
            return Vec::new();
        };
        if profile["completenessClaim"] != "producer-declared"
            || profile["resolutionSemantics"] != resolution
            || profile["producer"].is_null()
        {
            continue;
        }
        let value = (scope, &profile["producer"]);
        if admitted
            .insert(key, value)
            .is_some_and(|prev| prev != value)
        {
            return Vec::new();
        }
    }
    let mut paths = BTreeSet::new();
    for entry in sidecar["discoveryLedger"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["selectionDecision"] == "selected")
    {
        let scope = &entry["scope"];
        if !matches!(
            scope["language"].as_str(),
            Some("javascript" | "typescript")
        ) {
            continue;
        }
        if scope["selectedPathSetDigest"]
            .as_str()
            .and_then(|k| admitted.get(k))
            != Some(&(scope, &entry["selectedProducer"]))
        {
            let label = scope["selectedPaths"][0]
                .as_str()
                .or_else(|| entry["candidateIdentity"].as_str())
                .unwrap_or("<unknown>");
            paths.insert(label.to_owned());
        }
    }
    paths.into_iter().collect()
}

fn summarize_items(items: &[String], limit: usize) -> String {
    if items.len() <= limit {
        items.join(", ")
    } else {
        format!(
            "{} (+{} more)",
            items[..limit].join(", "),
            items.len() - limit
        )
    }
}

fn summarize_workspace_diagnostics(rows: &[Value]) -> String {
    let mut codes = BTreeSet::new();
    let mut roots = BTreeSet::new();
    let mut manifests = BTreeSet::new();
    for issue in rows {
        if let Some(code) = issue["code"].as_str().filter(|s| !s.is_empty()) {
            codes.insert(code.to_owned());
        }
        for root in issue["roots"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let label = if root == "." {
                "the repository root"
            } else {
                root
            };
            roots.insert(label.to_owned());
        }
        for path in issue["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["manifestPath"].as_str())
            .filter(|s| !s.is_empty())
        {
            manifests.insert(path.to_owned());
        }
    }
    let mut detail = if codes.is_empty() {
        "AMBIGUOUS_LAYOUT".to_owned()
    } else {
        codes.into_iter().collect::<Vec<_>>().join(", ")
    };
    if !roots.is_empty() {
        let list: Vec<_> = roots.into_iter().collect();
        detail.push_str(&format!(" in {}", summarize_items(&list, 5)));
    }
    if !manifests.is_empty() {
        let list: Vec<_> = manifests.into_iter().collect();
        detail.push_str(&format!(" (manifests: {})", summarize_items(&list, 5)));
    }
    detail
}

fn require_recordable_sources(sidecar: &Value, workspace: &Value) -> Result<(), Failure> {
    if sidecar["ordinaryMixed"] != true {
        return Ok(());
    }
    let mut causes = Vec::new();
    match workspace["diagnostics"].as_array() {
        None => causes.push("missing workspace diagnostics".to_owned()),
        Some(rows) if !rows.is_empty() => causes.push(summarize_workspace_diagnostics(rows)),
        Some(_) => {}
    }
    match sidecar["discoveryLedger"].as_array() {
        None => causes.push("missing discovery ledger".to_owned()),
        Some(entries) => {
            let mut unanalyzed = Vec::new();
            for entry in entries.iter().filter(|e| {
                e["selectionDecision"] == "selected" && e["analysisOutcome"] != "analyzed"
            }) {
                let path = entry["scope"]["selectedPaths"][0]
                    .as_str()
                    .or_else(|| entry["candidateIdentity"].as_str())
                    .unwrap_or("<unknown>");
                let outcome = entry["analysisOutcome"].as_str().unwrap_or("unknown");
                unanalyzed.push(format!("{path} ({outcome})"));
            }
            if !unanalyzed.is_empty() {
                causes.push(format!(
                    "non-analyzed candidates: {}",
                    summarize_items(&unanalyzed, 5)
                ));
            }
        }
    }
    #[cfg(feature = "native-analysis-preview")]
    if !recordable_compiler_scopes(sidecar) {
        let paths = non_recordable_compiler_paths(sidecar);
        if paths.is_empty() {
            causes.push("non-recordable compiler capability scope".to_owned());
        } else {
            causes.push(format!(
                "non-recordable compiler scope: {}",
                summarize_items(&paths, 5)
            ));
        }
    }
    if !causes.is_empty() {
        return Err(coded(
            "INVALID_TASK_INPUT",
            format!(
                "incomplete ordinary sources cannot record verification: {}. Run semctx index-health --json for details.",
                causes.join("; ")
            ),
        ));
    }
    Ok(())
}

fn build_index(
    root: &Path,
    workers: Value,
    mode: IndexMode,
) -> Result<(Value, bool, Value, Value), Failure> {
    let partial = mode == IndexMode::Navigation;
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
    if partial
        && (config["version"] != 2
            || config["selectionMode"] != "globs-v1"
            || generation.as_ref().is_some_and(|g| {
                !g.metadata().contains_key("native_partial_index_v1")
                    || g.metadata().contains_key("control_index_snapshot_v1")
            }))
    {
        return Err(
            "partial indexing requires ordinary version 2 and a new or explicitly partial store"
                .into(),
        );
    }
    #[cfg(feature = "native-analysis-preview")]
    if qualified {
        return Err(coded(
            "INVALID_TASK_INPUT",
            "qualified analysis is unavailable in the native preview",
        ));
    }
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
    #[cfg(not(feature = "native-analysis-preview"))]
    let semantics =
        IndexingSemantics::read(&root).map_err(|error| coded("CONFIG_INVALID", error))?;
    #[cfg(feature = "native-analysis-preview")]
    let (semantics, model) = IndexingSemantics::read_with_model(&root)
        .map_err(|error| coded("CONFIG_INVALID", error))?;
    let git = capture_index_git_state(&root).map_err(|error| coded("GIT_ERROR", error))?;
    let attestation_hash = attestations::set_hash(
        generation
            .as_ref()
            .and_then(|generation| generation.metadata().get("control_attestation_index_v1"))
            .map(String::as_str),
    )?;
    #[cfg(feature = "native-analysis-preview")]
    if mode != IndexMode::Navigation
        && config["version"] == 1
        && semantics.has_versioned_sources()
        && !semctx_sql_index::legacy_sql_excluded_by_typescript(&root)
        && let Ok(selection) = semctx_sql_index::observe_migration_inputs(&root, &config)
    {
        if mode == IndexMode::Record {
            return Err(coded(
                "INVALID_TASK_INPUT",
                "the authored SQL preview cannot record verification",
            ));
        }
        let sources = semantics.authored_sql_capture(&root, &model, git.head_commit.as_deref())
            .filter(|s| s["files"] == selection["files"] && s["candidates"] == selection["candidates"])
            .ok_or_else(|| coded("INVALID_TASK_INPUT",
                "SQL v1 requires the default configuration, committed migrations and semantic files, a clean checkout and no verification baseline"))?;
        let input = authored_sql::Inputs {
            root: &root,
            config: &config,
            git: &git,
            semantics: &semantics,
            model: &model,
            sources: &sources,
        };
        let payload = input.publish(&anchor, generation.as_ref(), workers)?;
        let inventory = json!({"files":sources["files"],"candidates":sources["candidates"]});
        return Ok((payload, false, config, inventory));
    }
    let request = json!({"schemaVersion": 1, "operation": if partial {"capture-partial"}else{"capture"}, "config": config, "workers": workers});
    let captured =
        backend::capture(&request).map_err(|error| coded("INVALID_TASK_INPUT", error))?;
    let analysis =
        backend::extract(&captured.request).map_err(|error| coded("INVALID_TASK_INPUT", error))?;
    if mode == IndexMode::Record {
        require_recordable_sources(&analysis.sidecar, &analysis.workspace)?;
    }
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
    let repository_name = semctx_git_observation::git_output(
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        64 * 1024,
    )
    .ok()
    .filter(|output| output.status.success())
    .and_then(|output| {
        let raw = std::str::from_utf8(&output.stdout).ok()?.trim();
        let common = canonical_repository_path(Path::new(raw)).ok()?;
        let name = common.parent()?.file_name()?.to_str()?;
        (!name.is_empty()).then(|| name.to_owned())
    })
    .or_else(|| {
        root.file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    })
    .ok_or("missing repository identity")?;
    let repository_identity = format!("repo:{repository_name}");
    let control = prepare_control_publication(
        &repository_identity,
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
            tool_version: crate::index_v2_shared::tool_version().ok_or("missing tool version")?,
        },
        attestation_hash,
        &git.tracked_patch,
    )
    .map_err(|error| format!("invalid control publication: {error:?}"))?;
    let mut metadata = plane.metadata;
    if partial {
        // Never install a control snapshot for a navigation-only index.
        // In particular, even an older client cannot use it to authorize work.
        metadata.insert(
            "native_partial_index_v1".into(),
            captured.input_hash.clone(),
        );
    } else {
        metadata.extend(control.metadata);
    }
    if qualified {
        metadata.insert("qualified_analysis_build_v1".into(), "complete".into());
    }
    let mut snapshot = analysis.rows.clone();
    snapshot["metadata"] = json!(metadata);
    let snapshot: IndexSnapshot = serde_json::from_value(snapshot)?;
    let validate = |stage: Option<&Path>| -> Result<(), Failure> {
        let current = backend::capture(&request).map_err(|error| coded("GIT_ERROR", error))?;
        if current.input_hash != captured.input_hash
            || (cfg!(feature = "native-analysis-preview") && current.request != captured.request)
            || current.request["discovery"]["candidates"]
                != captured.request["discovery"]["candidates"]
        {
            return Err(coded(
                "GIT_ERROR",
                "analysis inputs changed while the index was being built",
            ));
        }
        let checked = backend::workspace(&current, &analysis.rows)
            .map_err(|error| coded("GIT_ERROR", error))?;
        if checked != analysis.workspace {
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
        None => {
            anchor.publish_first_if(&snapshot, |stage| validate(Some(stage)))?;
            #[cfg(feature = "native-analysis-preview")]
            if matches!(
                mode,
                IndexMode::Ordinary | IndexMode::Navigation | IndexMode::Record
            ) && config["version"] == 2
                && config["selectionMode"] == "globs-v1"
            {
                runtime_files::initialize(&anchor);
            }
        }
    }
    let mut payload = payload(
        &analysis.rows,
        &analysis.references,
        &control.seal,
        &analysis.parallelism,
    )?;
    if partial {
        payload["freshnessSeal"] = Value::Null;
        payload["partial"] = json!(true);
        payload["canRunHighRiskControl"] = json!(false);
    }
    if partial || analysis.sidecar["ordinaryMixed"] == true {
        let mut counts = health::partial_coverage(&analysis.discovery_ledger);
        if partial {
            payload["coverage"] = counts;
        } else {
            // Health also evaluates capabilities and provenance. Do not copy
            // the navigation-only verdict into an ordinary index.
            counts
                .as_object_mut()
                .ok_or("missing source counts")?
                .remove("status");
            payload["sourceOutcomes"] = counts;
        }
        payload["limitations"]=json!(analysis.discovery_ledger.iter().filter(|row|
            row["selectionDecision"]=="selected" && (row["analysisOutcome"]!="analyzed" ||
            row["analysisReasons"].as_array().is_some_and(|reasons| !reasons.is_empty())))
            .map(|r|json!({"subject":r["candidateIdentity"],"outcome":r["analysisOutcome"],"reasons":r["analysisReasons"]})).collect::<Vec<_>>());
        payload["workspaceDiagnostics"] = analysis.workspace["diagnostics"].clone();
        payload["analysisInputHash"] = json!(captured.input_hash);
    }
    let discovery = captured.request["discovery"].clone();
    Ok((payload, semantics.stale_baseline, config, discovery))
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

#[cfg(test)]
mod recordable_source_tests {
    use super::*;

    fn clean_ordinary_mixed() -> (Value, Value) {
        let producer = json!({"identity": "@semantic-context/ts-analyzer/experimental-native-r0", "version": "5.9.3"});
        let scope = json!({
            "language": "typescript",
            "selectedPaths": ["src/index.ts"],
            "selectedPathSetDigest": "sha256:aaa"
        });
        let sidecar = json!({
            "ordinaryMixed": true,
            "capabilityProfiles": [{
                "scope": scope,
                "producer": producer,
                "completenessClaim": "producer-declared",
                "resolutionSemantics": "typescript-static-r0-v1"
            }],
            "discoveryLedger": [{
                "candidateIdentity": "typescript:src/index.ts",
                "scope": scope,
                "selectionDecision": "selected",
                "analysisOutcome": "analyzed",
                "selectedProducer": producer
            }]
        });
        let workspace = json!({"diagnostics": []});
        (sidecar, workspace)
    }

    #[test]
    fn require_recordable_sources_names_ambiguous_layout_and_diagnostic_command() {
        let (sidecar, mut workspace) = clean_ordinary_mixed();
        assert!(require_recordable_sources(&sidecar, &workspace).is_ok());

        workspace["diagnostics"] = json!([{
            "code": "AMBIGUOUS_LAYOUT",
            "roots": ["packages/alpha", "packages/beta"],
            "message": "Workspace identity 'shared' is ambiguous.",
            "evidence": [
                {"manifestPath": "packages/alpha/package.json", "field": "name", "value": "shared"},
                {"manifestPath": "packages/beta/package.json", "field": "name", "value": "shared"}
            ]
        }]);
        let err = require_recordable_sources(&sidecar, &workspace)
            .unwrap_err()
            .to_string();
        for expected in [
            "incomplete ordinary sources cannot record verification",
            "AMBIGUOUS_LAYOUT",
            "packages/alpha, packages/beta",
            "packages/alpha/package.json, packages/beta/package.json",
            "semctx index-health --json",
        ] {
            assert!(err.contains(expected), "{expected} missing in {err}");
        }
    }

    #[test]
    fn require_recordable_sources_names_unanalyzed_candidates_and_diagnostic_command() {
        let (mut sidecar, workspace) = clean_ordinary_mixed();
        sidecar["discoveryLedger"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "candidateIdentity": "typescript:src/types.d.ts",
                "scope": {"language": "typescript", "selectedPaths": ["src/types.d.ts"]},
                "selectionDecision": "selected",
                "analysisOutcome": "unsupported"
            }));
        let err = require_recordable_sources(&sidecar, &workspace)
            .unwrap_err()
            .to_string();
        for expected in [
            "incomplete ordinary sources cannot record verification",
            "src/types.d.ts (unsupported)",
            "semctx index-health --json",
        ] {
            assert!(err.contains(expected), "{expected} missing in {err}");
        }
    }
}
