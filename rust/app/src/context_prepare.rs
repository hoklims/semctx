use crate::{cli_readiness_refusal::read_config, context_artifacts, index_v2_shared, readiness};
use semctx_cli_args::parse_args;
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use semctx_context_pack::{
    build_python_context_pack, build_sql_context_pack, build_typescript_context_pack,
    render_context_console, render_context_pack,
};
use semctx_index_snapshot::{
    checkpointed_database_path, decode_index_fact_rows, decode_repository_facts,
    decode_sql_fact_rows, read_checkpointed_index_health_snapshot,
};
use semctx_index_write::{capture_context_pack_inputs, save_index_context_pack};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);
const PROVIDER_VERSION_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProviderStatus {
    None,
    Absent {
        provider: String,
        detail: String,
    },
    Failed {
        provider: String,
        code: &'static str,
        detail: String,
    },
}

pub(crate) fn probe_semantic_provider(config: &Value) -> ProviderStatus {
    let provider = config["semanticProvider"].as_str().unwrap_or("");
    match provider {
        "" | "none" => ProviderStatus::None,
        "cocoindex" => probe_cocoindex_cli("ccc", &[], PROVIDER_VERSION_TIMEOUT),
        other => ProviderStatus::Absent {
            provider: other.to_owned(),
            detail: format!("semantic provider '{other}' is not installed or supported"),
        },
    }
}

pub(crate) fn probe_cocoindex_cli(
    command: &str,
    command_args: &[&str],
    timeout: Duration,
) -> ProviderStatus {
    let mut cmd = Command::new(command);
    cmd.args(command_args)
        .arg("version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return ProviderStatus::Absent {
                provider: "cocoindex".to_owned(),
                detail: format!("cocoindex CLI ('{command}') is not installed or not on PATH"),
            };
        }
        Err(error) => {
            return ProviderStatus::Failed {
                provider: "cocoindex".to_owned(),
                code: "PROCESS_FAILURE",
                detail: format!("cocoindex CLI ('{command}') could not start: {error}"),
            };
        }
    };
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return ProviderStatus::Failed {
                    provider: "cocoindex".to_owned(),
                    code: "TIMEOUT",
                    detail: format!(
                        "cocoindex CLI ('{command}') exceeded {}ms",
                        timeout.as_millis()
                    ),
                };
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return ProviderStatus::Failed {
                    provider: "cocoindex".to_owned(),
                    code: "PROCESS_FAILURE",
                    detail: format!("cocoindex CLI ('{command}') wait failed: {error}"),
                };
            }
        }
    };
    let mut stdout = Vec::new();
    if let Some(handle) = child.stdout.take() {
        let _ = handle.take(4096).read_to_end(&mut stdout);
    }
    if !status.success() {
        return ProviderStatus::Failed {
            provider: "cocoindex".to_owned(),
            code: "PROCESS_FAILURE",
            detail: format!("cocoindex CLI exited with status {status}"),
        };
    }
    let version = String::from_utf8(stdout).unwrap_or_default();
    let version = version.trim();
    if !is_semver(version) {
        return ProviderStatus::Failed {
            provider: "cocoindex".to_owned(),
            code: "INVALID_OUTPUT",
            detail: "cocoindex CLI returned a non-semver version string".to_owned(),
        };
    }
    ProviderStatus::Failed {
        provider: "cocoindex".to_owned(),
        code: "PROVIDER_UNSUPPORTED_IN_NATIVE_RUNTIME",
        detail: format!(
            "cocoindex {version} is installed, but native context prepare does not promote unsealed provider candidates"
        ),
    }
}

fn is_semver(value: &str) -> bool {
    let core = value
        .split_once(['-', '+'])
        .map_or(value, |(prefix, _)| prefix);
    let mut parts = core.split('.');
    let valid_num = |part: Option<&str>| {
        part.is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    };
    valid_num(parts.next())
        && valid_num(parts.next())
        && valid_num(parts.next())
        && parts.next().is_none()
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn attach_unsealed_provider_candidates(
    pack: &mut Value,
    candidates: &[Value],
) -> Result<(), String> {
    let Some(warnings) = pack
        .get_mut("meta")
        .and_then(|meta| meta.get_mut("warnings"))
        .and_then(Value::as_array_mut)
    else {
        return Err("context pack is missing meta.warnings".to_owned());
    };
    for candidate in candidates {
        let provider = candidate["provider"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "provider candidate is missing provider name".to_owned())?;
        let file_path = candidate["filePath"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "provider candidate is missing filePath".to_owned())?;
        warnings.push(json!(format!(
            "[PROVIDER_FACT_UNSEALED] Provider candidate {provider}:{file_path} is diagnostic-only; ignored."
        )));
    }
    Ok(())
}

fn verify_rust_plane_non_negative(plane: &Value) -> Result<(), &'static str> {
    let profiles = plane["sidecar"]["capabilityProfiles"]
        .as_array()
        .ok_or("CAPABILITY_MISSING")?;
    for profile in profiles {
        if profile["scope"]["language"] == "rust"
            && (profile["completenessClaim"] != "partial"
                || profile["negativeEvidenceEligible"] != false)
        {
            return Err("CAPABILITY_MISSING");
        }
    }
    Ok(())
}

fn analyzed_paths_from_plane(plane: &Value) -> Result<BTreeSet<String>, &'static str> {
    let entries = plane["sidecar"]["discoveryLedger"]
        .as_array()
        .ok_or("STORE_ERROR")?;
    let mut analyzed = BTreeSet::new();
    for entry in entries {
        if entry["selectionDecision"] != "selected" || entry["analysisOutcome"] != "analyzed" {
            continue;
        }
        if let Some(paths) = entry["scope"]["selectedPaths"].as_array() {
            for path in paths.iter().filter_map(Value::as_str) {
                analyzed.insert(path.to_owned());
            }
        }
    }
    Ok(analyzed)
}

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
    let pack = match semctx_context_pack::build_targeted_context_pack(
        facts,
        &frame,
        now,
        &graph.analyzed,
        allow_implicit_python,
    ) {
        Ok(pack) => pack,
        Err(semctx_context_pack::PackError::UnsupportedTask)
            if config["languages"]["rust"] == "on"
                && graph.analyzed.iter().any(|path| path.ends_with(".rs")) =>
        {
            semctx_context_pack::build_mixed_context_pack(facts, &frame, now).ok()?
        }
        Err(_) => return None,
    };
    // Check renderability before either entry point can store a task.
    render_context_pack(&pack).ok()?;
    Some((frame, pack))
}

fn build_v2_rust_pack(
    root: &Path,
    task_frame: &Value,
    now: &str,
) -> Result<Value, (&'static str, String)> {
    let snapshot = read_checkpointed_index_health_snapshot(root)
        .map_err(|error| ("STORE_ERROR", format!("cannot read checkpointed index: {error:?}")))?;
    let plane_raw = snapshot
        .plane_a_index_snapshot
        .clone()
        .ok_or_else(|| ("STORE_ERROR", "missing plane_a_index_snapshot_v1 metadata".to_owned()))?;
    let plane: Value = serde_json::from_str(&plane_raw)
        .map_err(|error| ("STORE_ERROR", format!("invalid plane_a_index_snapshot_v1: {error}")))?;
    verify_rust_plane_non_negative(&plane).map_err(|code| {
        (
            code,
            "Rust capability profile must remain partial with negativeEvidenceEligible: false"
                .to_owned(),
        )
    })?;
    let analyzed = analyzed_paths_from_plane(&plane)
        .map_err(|code| (code, "invalid discovery ledger in plane_a_index_snapshot_v1".to_owned()))?;
    if analyzed.is_empty() {
        return Err((
            "INVALID_TASK_INPUT",
            "no analyzed source files are available for context pack assembly".to_owned(),
        ));
    }
    let facts = decode_repository_facts(snapshot)
        .map_err(|error| ("STORE_ERROR", format!("cannot decode repository facts: {error}")))?;
    match semctx_context_pack::build_targeted_context_pack(&facts, task_frame, now, &analyzed, false)
    {
        Ok(pack) => Ok(pack),
        Err(semctx_context_pack::PackError::UnsupportedTask) => {
            semctx_context_pack::build_mixed_context_pack(&facts, task_frame, now).map_err(|error| {
                (
                    "INVALID_TASK_INPUT",
                    format!("task frame cannot be resolved against indexed Rust facts: {error}"),
                )
            })
        }
        Err(error) => Err((
            "STORE_ERROR",
            format!("could not build context pack from indexed Rust facts: {error}"),
        )),
    }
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
    let rust_v2_enabled =
        config_version == ConfigVersion::V2 && config["languages"]["rust"] == "on";
    if rust_v2_enabled {
        match probe_semantic_provider(&config) {
            ProviderStatus::None => {}
            ProviderStatus::Absent { provider, detail } => {
                return Some(report_error(
                    "PROVIDER_UNAVAILABLE",
                    &detail,
                    Some(&json!({"provider": provider, "status": "absent"})),
                ));
            }
            ProviderStatus::Failed {
                provider,
                code,
                detail,
            } => {
                return Some(report_error(
                    "PROVIDER_FAILURE",
                    &detail,
                    Some(&json!({"provider": provider, "status": "failed", "cause": code})),
                ));
            }
        }
    } else if config["semanticProvider"] != "none" {
        return None;
    }
    if config_version == ConfigVersion::V2
        && (config["selectionMode"] != "globs-v1"
            || config.get("analysisProfile").is_some()
            || !cfg!(feature = "native-analysis-preview")
                && config["languages"]["python"] != "on"
                && !rust_v2_enabled)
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
        match v2_context(&root, &generation, &config, &now, |_| {
            inputs.task_frame().clone()
        }) {
            Some((_, pack)) => pack,
            None if rust_v2_enabled => match build_v2_rust_pack(&root, inputs.task_frame(), &now) {
                Ok(pack) => pack,
                Err((code, message)) => return Some(report_error(code, &message, None)),
            },
            None => return None,
        }
    } else {
        existing()?
    };
    #[cfg(not(feature = "native-analysis-preview"))]
    let pack = if rust_v2_enabled {
        match build_v2_rust_pack(&root, inputs.task_frame(), &now) {
            Ok(pack) => pack,
            Err((code, message)) => return Some(report_error(code, &message, None)),
        }
    } else {
        existing()?
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsealed_provider_candidates_remain_diagnostic_only() {
        let mut pack = json!({
            "authoritativeClaims": [],
            "hardConstraints": [],
            "primaryNodes": [{"id": "sym:function:domain/src/reservation.rs:confirm"}],
            "meta": {
                "candidateProviders": [],
                "warnings": ["ADR 0038 bounded Rust facts are partial (negativeEvidenceEligible: false); absence of a symbol or relation does not establish non-existence."]
            }
        });
        let before_claims = pack["authoritativeClaims"].clone();
        let before_primary = pack["primaryNodes"].clone();
        attach_unsealed_provider_candidates(
            &mut pack,
            &[json!({"provider": "cocoindex", "filePath": "app/src/main.rs", "score": 0.9})],
        )
        .unwrap();
        assert_eq!(pack["authoritativeClaims"], before_claims);
        assert_eq!(pack["primaryNodes"], before_primary);
        assert_eq!(pack["meta"]["candidateProviders"], json!([]));
        assert!(
            pack["meta"]["warnings"]
                .as_array()
                .unwrap()
                .contains(&json!("[PROVIDER_FACT_UNSEALED] Provider candidate cocoindex:app/src/main.rs is diagnostic-only; ignored."))
        );
    }

    #[test]
    fn probe_cocoindex_distinguishes_absent_from_failure() {
        let absent = probe_cocoindex_cli(
            "semctx-nonexistent-ccc-binary-xyz",
            &[],
            Duration::from_millis(500),
        );
        assert!(matches!(absent, ProviderStatus::Absent { .. }));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            let invalid = dir.path().join("invalid-ccc");
            std::fs::write(&invalid, "#!/bin/sh\necho not-a-version\n").unwrap();
            let mut perms = std::fs::metadata(&invalid).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&invalid, perms).unwrap();
            let status = probe_cocoindex_cli(
                invalid.to_str().unwrap(),
                &[],
                Duration::from_secs(2),
            );
            assert!(matches!(
                status,
                ProviderStatus::Failed {
                    code: "INVALID_OUTPUT",
                    ..
                }
            ));

            let ok = dir.path().join("ok-ccc");
            std::fs::write(&ok, "#!/bin/sh\necho 1.2.3\n").unwrap();
            let mut perms = std::fs::metadata(&ok).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&ok, perms).unwrap();
            let status = probe_cocoindex_cli(ok.to_str().unwrap(), &[], Duration::from_secs(2));
            assert!(matches!(
                status,
                ProviderStatus::Failed {
                    code: "PROVIDER_UNSUPPORTED_IN_NATIVE_RUNTIME",
                    ..
                }
            ));
        }
    }
}
