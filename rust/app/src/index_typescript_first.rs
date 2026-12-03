#[cfg(unix)]
use rustix::fs::{Mode, OFlags, openat};
use semctx_cli_args::parse_args;
use semctx_index_publication::{
    PublicationInput, observe_clean_status, prepare_plane_a, prepare_publication,
};
use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot, SCHEMA_VERSION};
use semctx_legacy_ts_observe::observation::{Request, observe};
use semctx_sql_index::PreparedIndex;
use semctx_verification_state_native::capture_clean_git_state;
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
    let record = cfg!(any(
        unix,
        all(
            windows,
            feature = "legacy-typescript-windows-verify-preview"
        )
    )) && parsed.flag_bool("legacy-typescript-record-preview")
        && parsed.flag_bool("record");
    let valid_options = parsed.flag_bool("json")
        && parsed.duplicate_flags().is_empty()
        && parsed.flags().iter().all(|(name, value)| match *name {
            "json" | "root" | "legacy-typescript-index-preview" => true,
            "record" | "legacy-typescript-record-preview" => {
                record && *value == semctx_cli_args::FlagValue::Present
            }
            _ => false,
        });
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
    let result = publish(&anchor, anchor.root_path(), requested_root, record);
    #[cfg(windows)]
    let result = publish(&anchor, configuration.path(), record);
    match result {
        Ok(PublicationOutcome::Indexed(report, exit)) => {
            println!("{report}");
            Some(exit)
        }
        #[cfg(any(
            unix,
            all(windows, feature = "legacy-typescript-windows-verify-preview")
        ))]
        Ok(PublicationOutcome::Rebuilt(message)) => {
            Some(super::index_record::Outcome::Rebuilt(message).write())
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
    Indexed(String, i32),
    #[cfg(any(
        unix,
        all(windows, feature = "legacy-typescript-windows-verify-preview")
    ))]
    Rebuilt(String),
    #[cfg(unix)]
    TruncatedConfig(String),
}

fn layout(root: &Path, staging: Option<&Path>, indexed: bool) -> Result<(), Box<dyn Error>> {
    let workspace = root.join(".semctx");
    if !fs::symlink_metadata(&workspace)?.is_dir() {
        return Err("unsupported workspace".into());
    }
    let mut config = false;
    let mut database = false;
    for entry in fs::read_dir(workspace)? {
        let entry = entry?;
        if staging.is_some_and(|path| path.file_name() == Some(&entry.file_name())) {
            continue;
        }
        let name = entry.file_name();
        if entry.file_type()?.is_file() && name == "config.json" {
            config = true;
        } else if indexed && entry.file_type()?.is_file() && name == "semctx.db" {
            database = true;
        } else if indexed {
            return Err(
                "recording requires .semctx/config.json and its checkpointed database alone".into(),
            );
        } else {
            return Err("first index requires .semctx/config.json alone".into());
        }
    }
    if !config {
        return Err("missing config.json".into());
    }
    if indexed && !database {
        return Err("missing semctx.db".into());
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
    _record: bool,
) -> Result<PublicationOutcome, Box<dyn Error>> {
    layout(root, None, false)?;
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
    let prepared = prepare(
        root,
        &observed.0,
        &at,
        &version,
        head,
        &before.1,
        cfg!(unix) && !_record,
    )?;
    let report = super::index_record::index_payload(&prepared, json!(1))?;
    let output = serde_json::to_string_pretty(&report)?;
    let mut rows = prepared.rows.clone();
    rows["metadata"] = serde_json::to_value(&prepared.metadata)?;
    let snapshot: IndexSnapshot = serde_json::from_value(rows)?;
    anchor.publish_first_if(&snapshot, |staging| {
        if capture_clean_git(root)? != before || observe_rows(root, &at)? != observed {
            return Err("TypeScript analysis inputs changed before first publication".into());
        }
        layout(root, Some(staging), false)
    })?;
    #[cfg(any(
        unix,
        all(windows, feature = "legacy-typescript-windows-verify-preview")
    ))]
    if _record {
        return Ok(
            match record(
                #[cfg(unix)]
                anchor,
                &snapshot,
                root,
                &before,
                observed.1,
                &at,
                report,
            ) {
                Ok((output, exit)) => PublicationOutcome::Indexed(output, exit),
                Err(error) => PublicationOutcome::Rebuilt(error.to_string()),
            },
        );
    }
    Ok(PublicationOutcome::Indexed(output, 0))
}

#[cfg(any(
    unix,
    all(windows, feature = "legacy-typescript-windows-verify-preview")
))]
fn record(
    #[cfg(unix)] workspace: &FirstIndexWorkspace,
    snapshot: &IndexSnapshot,
    root: &Path,
    before: &(Value, Vec<u8>),
    source: [u8; 32],
    at: &str,
    mut report: Value,
) -> Result<(String, i32), Box<dyn Error>> {
    #[cfg(windows)]
    use semctx_legacy_ts_observe::WindowsStatusRoot;
    use semctx_legacy_ts_observe::observation::{source_digest, verified_config};

    #[cfg(unix)]
    workspace.current_workspace()?;

    let git = capture_clean_git(root)?;
    if &git != before {
        return Err("the rebuilt index inputs changed during recovery verification".into());
    }
    #[cfg(windows)]
    let anchor = WindowsStatusRoot::open(root)?;
    #[cfg(windows)]
    if !anchor.has_database() {
        return Err("the rebuilt index is no longer available".into());
    }
    #[cfg(windows)]
    let root = anchor.path();
    layout(root, None, true)?;
    if source_digest(root, at)? != source {
        return Err("the rebuilt index inputs changed during recovery verification".into());
    }
    let mut metadata = snapshot.metadata.clone();
    metadata.extend([
        ("schema_version".to_owned(), SCHEMA_VERSION.to_owned()),
        (
            "node_count".to_owned(),
            snapshot.graph.nodes.len().to_string(),
        ),
        (
            "edge_count".to_owned(),
            snapshot.graph.edges.len().to_string(),
        ),
    ]);
    let graph_hash = report["freshnessSeal"]["repositoryGraphHash"]
        .as_str()
        .ok_or("missing rebuilt graph binding")?
        .to_owned();
    let rows = persisted_record_rows(root, &metadata, &graph_hash)?;
    let config = verified_config(root)?;
    let verification = semctx_verify_diff::compute_legacy_diff(&[], &rows, &config, &[])?.report;
    let exit = match verification["verdict"].as_str() {
        Some("PASS" | "WARN") => 0,
        Some("BLOCK") => 3,
        _ => return Err("invalid verification verdict".into()),
    };
    let input = json!({
        "before": before.0, "after": git.0,
        "analyzedSourceHash": git.0["analyzedSourceHash"],
        "verdict": verification["verdict"], "recordedAt": at,
    });
    report["verification"] = json!({ "recorded": true, "report": verification });
    let output = serde_json::to_string_pretty(&report)?;
    let validate_publication = |staging: &Path| {
        let validate = || -> Result<(), Box<dyn Error>> {
            if capture_clean_git(root)? != git || source_digest(root, at)? != source {
                return Err("the rebuilt index inputs changed during recovery verification".into());
            }
            layout(root, Some(staging), true)?;
            if persisted_record_rows(root, &metadata, &graph_hash)? != rows
                || verified_config(root)? != config
            {
                return Err("the analyzed index changed during recovery verification".into());
            }
            layout(root, Some(staging), true)?;
            #[cfg(unix)]
            workspace.current_workspace()?;
            Ok(())
        };
        validate().map_err(|error| std::io::Error::other(error.to_string()))
    };
    #[cfg(unix)]
    semctx_verification_state_native::publish_first_in_workspace_with_stage_if(
        workspace.current_workspace()?,
        &input.to_string(),
        |staging| validate_publication(Path::new(staging)),
    )?;
    #[cfg(windows)]
    semctx_verification_state_native::publish_first_if(
        root,
        &input.to_string(),
        validate_publication,
    )?;
    Ok((output, exit))
}

#[cfg(any(
    unix,
    all(windows, feature = "legacy-typescript-windows-verify-preview")
))]
fn persisted_record_rows(
    root: &Path,
    expected_metadata: &std::collections::BTreeMap<String, String>,
    expected_graph_hash: &str,
) -> Result<Value, Box<dyn Error>> {
    let generation = semctx_index_write::capture_index_generation(&root.join(".semctx/semctx.db"))?;
    if generation.metadata() != expected_metadata {
        return Err("the rebuilt index metadata differs from the published generation".into());
    }
    let raw = generation.raw_repository_rows()?;
    let rows = semctx_index_snapshot::decode_index_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )?;
    if semctx_index_publication::repository_facts_hash(&rows)? != expected_graph_hash {
        return Err("the rebuilt index facts differ from the published generation".into());
    }
    Ok(rows)
}

fn capture_clean_git(root: &Path) -> Result<(Value, Vec<u8>), Box<dyn Error>> {
    let state = capture_clean_git_state(root)?;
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
    if !status.status.success()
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
    plain_unix: bool,
) -> Result<PreparedIndex, Box<dyn Error>> {
    let captured = &observed["snapshot"];
    let rows = &observed["rows"];
    let references = &observed["references"]["references"];
    let claimless = rows["claims"] == json!([]);
    let claims_admitted = if cfg!(unix) {
        (claimless && observed["claimVerdict"] == "claimless")
            || (plain_unix && !claimless && observed["claimVerdict"] == "direct-types")
    } else {
        claimless
    };
    if !claims_admitted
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
