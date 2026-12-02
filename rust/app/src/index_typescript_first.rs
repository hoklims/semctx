#[cfg(unix)]
use rustix::fs::{Mode, OFlags, openat};
use semctx_cli_args::parse_args;
use semctx_index_publication::{
    PublicationInput, observe_clean_status, prepare_plane_a, prepare_publication,
};
use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot, SCHEMA_VERSION};
use semctx_legacy_ts_observe::observation::{Request, observe};
use semctx_sql_index::PreparedIndex;
use semctx_verification_state_native::capture_recordable_git_observation;
use serde_json::{Value, json};
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::{
    fs::File,
    io::Read,
    path::{Component, PathBuf},
};

use super::index_read::tool_version;

const TIMESTAMP: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    if parsed.positionals() != ["index"] || !parsed.flag_bool("legacy-typescript-index-preview") {
        return None;
    }
    let valid_options = parsed.flag_bool("json")
        && parsed.duplicate_flags().is_empty()
        && parsed
            .flags()
            .iter()
            .all(|(name, _)| matches!(*name, "json" | "root" | "legacy-typescript-index-preview"));
    if !valid_options {
        return Some(refuse("requires a plain first index with --json"));
    }
    let requested_root = if parsed.flags().iter().any(|(name, _)| *name == "root") {
        let root = parsed
            .flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'));
        let Some(root) = root else {
            return Some(refuse("invalid root"));
        };
        Some(Path::new(root))
    } else {
        None
    };
    #[cfg(windows)]
    let configuration = match semctx_legacy_ts_observe::WindowsStatusRoot::open(
        requested_root.unwrap_or_else(|| Path::new(".")),
    ) {
        Ok(root) if !root.has_database() => root,
        _ => {
            return Some(refuse(
                "requires an ordinary initialized workspace with absent database",
            ));
        }
    };
    let anchor = requested_root.map_or_else(
        FirstIndexWorkspace::from_current_dir,
        FirstIndexWorkspace::from_root,
    );
    let Ok(anchor) = anchor else {
        return Some(refuse("requires an ordinary initialized workspace"));
    };
    #[cfg(unix)]
    let result = publish(&anchor, anchor.root_path(), requested_root);
    #[cfg(windows)]
    let result = publish(&anchor, configuration.path());
    match result {
        Ok(PublicationOutcome::Indexed(report)) => {
            println!("{report}");
            Some(0)
        }
        #[cfg(unix)]
        Ok(PublicationOutcome::TruncatedConfig(details)) => {
            eprintln!("ERROR [CONFIG_INVALID] config.json is not valid JSON");
            println!("{details}");
            Some(1)
        }
        Err(error) => Some(refuse(&error.to_string())),
    }
}

fn refuse(message: &str) -> i32 {
    eprintln!("semctx: [LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED] {message}");
    1
}

enum PublicationOutcome {
    Indexed(String),
    #[cfg(unix)]
    TruncatedConfig(String),
}

fn layout(root: &Path, staging: Option<&Path>) -> Result<(), Box<dyn Error>> {
    let workspace = root.join(".semctx");
    if !fs::symlink_metadata(&workspace)?.is_dir() {
        return Err("unsupported workspace".into());
    }
    let mut config = false;
    for entry in fs::read_dir(workspace)? {
        let entry = entry?;
        if staging.is_some_and(|path| path.file_name() == Some(&entry.file_name())) {
            continue;
        }
        if entry.file_name() != "config.json" || !entry.file_type()?.is_file() {
            return Err("first index requires .semctx/config.json alone".into());
        }
        config = true;
    }
    if !config {
        return Err("missing config.json".into());
    }
    Ok(())
}

#[cfg(unix)]
fn is_single_opening_brace(anchor: &FirstIndexWorkspace) -> Result<bool, Box<dyn Error>> {
    let file = openat(
        anchor.current_workspace()?,
        "config.json",
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?;
    let file = File::from(file);
    if !file.metadata()?.is_file() {
        return Err("unsupported config.json".into());
    }
    let mut bytes = Vec::new();
    file.take(2).read_to_end(&mut bytes)?;
    Ok(bytes == b"{")
}

fn observe_rows(root: &Path, at: &str) -> Result<(Value, [u8; 32]), Box<dyn Error>> {
    let observation = observe(root, Request::PublicationAt(at))?;
    Ok((
        serde_json::from_str(&observation.json)?,
        observation.source_digest,
    ))
}

#[cfg(unix)]
fn diagnostic_config_path(root: &Path) -> PathBuf {
    let mut path = PathBuf::new();
    for component in root.join(".semctx/config.json").components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if path.file_name().is_some_and(|last| last != "..") => {
                path.pop();
            }
            Component::ParentDir if path.has_root() => {}
            _ => path.push(component.as_os_str()),
        }
    }
    path
}

fn publish(
    anchor: &FirstIndexWorkspace,
    root: &Path,
    #[cfg(unix)] requested_root: Option<&Path>,
) -> Result<PublicationOutcome, Box<dyn Error>> {
    layout(root, None)?;
    #[cfg(unix)]
    if is_single_opening_brace(anchor)? {
        let config_path = diagnostic_config_path(requested_root.unwrap_or(root));
        let details = json!({
            "path": config_path.to_str().ok_or("unsupported config path")?,
            "cause": "SyntaxError: JSON Parse error: Expected '}'"
        });
        return Ok(PublicationOutcome::TruncatedConfig(
            serde_json::to_string_pretty(&details)?,
        ));
    }
    let before = capture_clean_git(root)?;
    let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
    let observed = observe_rows(root, &at)?;
    let version = tool_version().ok_or("missing tool version")?;
    let prepared = prepare(root, &observed.0, &at, &version, head, &before.1)?;
    let report = super::index_record::index_payload(&prepared, json!(1))?;
    let output = serde_json::to_string_pretty(&report)?;
    let mut rows = prepared.rows;
    rows["metadata"] = serde_json::to_value(prepared.metadata)?;
    let snapshot: IndexSnapshot = serde_json::from_value(rows)?;
    anchor.publish_first_if(&snapshot, |staging| {
        if capture_clean_git(root)? != before || observe_rows(root, &at)? != observed {
            return Err("TypeScript analysis inputs changed before first publication".into());
        }
        layout(root, Some(staging))
    })?;
    Ok(PublicationOutcome::Indexed(output))
}

fn capture_clean_git(root: &Path) -> Result<(Value, Vec<u8>), Box<dyn Error>> {
    let (state, patch) = capture_recordable_git_observation(root)?;
    let status = semctx_git_observation::git_object_output(
        root,
        &[
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--",
            ".",
        ],
        1024 * 1024,
    )?;
    if !patch.is_empty()
        || !status.status.success()
        || !status.stderr.is_empty()
        || state["headCommit"]
            != observe_clean_status(&status.stdout).map_err(|error| format!("{error:?}"))?
    {
        return Err("first index requires clean tracked TypeScript sources".into());
    }
    Ok((state, status.stdout))
}

fn prepare(
    root: &Path,
    observed: &Value,
    at: &str,
    version: &str,
    head: &str,
    git_status: &[u8],
) -> Result<PreparedIndex, Box<dyn Error>> {
    let captured = &observed["snapshot"];
    let rows = &observed["rows"];
    let references = &observed["references"]["references"];
    if rows["claims"] != json!([])
        || references != &json!([])
        || observed["toolVersion"] != version
        || captured["workspace"]["diagnostics"] != json!([])
    {
        return Err("unsupported legacy TypeScript first-index facts".into());
    }
    let plane = prepare_plane_a(
        rows,
        &captured["sidecar"],
        &captured["workspace"],
        references,
        at,
        head,
    )?;
    let bound: Value = serde_json::from_str(
        plane
            .metadata
            .get("plane_a_index_snapshot_v1")
            .ok_or("missing Plane A")?,
    )?;
    if plane.graph_hash != observed["repositoryGraphHash"] || bound != *captured {
        return Err("TypeScript observations do not bind the same facts".into());
    }
    let control = prepare_publication(
        root,
        PublicationInput {
            captured_at: at.to_owned(),
            repository_identity: captured["workspace"]["repositoryId"]
                .as_str()
                .ok_or("missing repository identity")?
                .into(),
            git_status: git_status.to_vec(),
            repository_graph_hash: plane.graph_hash,
            analysis_input_hash: observed["analysisInputHash"]
                .as_str()
                .ok_or("missing analysis inputs")?
                .into(),
            tracked_patch: Vec::new(),
            plane_a_index_snapshot_hash: plane.snapshot_hash,
            store_schema_version: SCHEMA_VERSION.parse()?,
            tool_version: version.to_owned(),
            attestation_absent: true,
        },
    )
    .map_err(|error| format!("{error:?}"))?;
    let mut metadata = plane.metadata;
    metadata.extend(control.metadata);
    Ok(PreparedIndex {
        rows: rows.clone(),
        metadata,
        seal: control.seal,
    })
}
