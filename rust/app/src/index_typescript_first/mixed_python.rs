use super::{
    IndexSnapshot, RetainedInput, TIMESTAMP, capture_clean_git, decode_record_rows, layout,
    observe_clean_status, open_nofollow_directory_chain, prepare, read_guarded_stage,
    record_metadata, tool_version,
};
use crate::index_record::{Outcome, index_payload};
use semctx_index_publication::observe_empty_model;
use semctx_index_snapshot::{checkpointed_database_path, read_immutable_checkpointed_index};
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_legacy_ts_observe::observation::{
    matches_typescript_python_v2_config, observe_retained_typescript_python_v2,
};
use semctx_verification_state_native::publish_first_in_workspace_with_stage_if;
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::io;
use std::os::fd::AsFd;
use std::path::Path;

type Failure = Box<dyn std::error::Error>;

pub(super) fn first_candidate(anchor: &FirstIndexWorkspace) -> bool {
    layout(anchor.root_path(), None, false, false).is_ok()
        && anchor
            .current_workspace()
            .ok()
            .and_then(|workspace| RetainedInput::open(workspace, OsStr::new("config.json")).ok())
            .is_some_and(|input| {
                std::str::from_utf8(&input.bytes).is_ok_and(matches_typescript_python_v2_config)
            })
}

pub(super) fn record(anchor: &FirstIndexWorkspace, as_json: bool) -> Result<Outcome, Failure> {
    let root = anchor.root_path();
    layout(root, None, false, false)?;
    let before = capture_clean_git(root)?;
    let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
    let (observed, inputs) = observe_retained_typescript_python_v2(root, &at)?;
    let observed: Value = serde_json::from_str(&observed.json)?;
    let (python_path, python_bytes) = inputs.python_source();
    semctx_python_extract::verify_single_mixed_python_source(
        inputs.config(),
        python_path,
        python_bytes,
        &observed,
    )?;

    let version = tool_version().ok_or("missing tool version")?;
    let prepared = prepare(root, &observed, &at, &version, head, &before.1, &[])?;
    let mut payload = index_payload(&prepared, json!(1))?;
    let graph_hash = prepared.seal["repositoryGraphHash"]
        .as_str()
        .ok_or("missing mixed graph binding")?;
    let mut rows = prepared.rows.clone();
    rows["metadata"] = serde_json::to_value(&prepared.metadata)?;
    let snapshot: IndexSnapshot = serde_json::from_value(rows)?;
    let metadata = record_metadata(&snapshot);
    let unchanged_git = || -> Result<(), Failure> {
        if capture_clean_git(root)? != before {
            return Err("TypeScript and Python Git inputs changed during first index".into());
        }
        Ok(())
    };
    let unchanged_inputs = || -> Result<(), Failure> {
        inputs.revalidate()?;
        if observe_empty_model(root).map_err(|error| format!("{error:?}"))?
            != prepared.seal["semanticModelHash"]
        {
            return Err("TypeScript and Python semantic inputs changed during first index".into());
        }
        Ok(())
    };

    let name = OsStr::new("semctx.db");
    let mut published = None;
    anchor.publish_first_if(&snapshot, |staging| {
        unchanged_git()?;
        let chain = open_nofollow_directory_chain(staging)?;
        let directory = chain.last().ok_or("missing TypeScript and Python stage")?;
        let database = RetainedInput::open(directory.as_fd(), name)?;
        decode_record_rows(
            read_guarded_stage(staging, database.opened_file(), &metadata)?,
            graph_hash,
        )?;
        unchanged_inputs()?;
        layout(root, Some(staging), false, false)?;
        anchor.current_workspace()?;
        let current = open_nofollow_directory_chain(staging)?;
        let current = current
            .last()
            .ok_or("missing TypeScript and Python stage")?;
        for sidecar in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
            if !rustix::fs::statat(current, sidecar, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                .is_err_and(|error| error == rustix::io::Errno::NOENT)
            {
                return Err("TypeScript and Python staged SQLite sidecar is present".into());
            }
        }
        if !database.matches(RetainedInput::open(current.as_fd(), name)?)? {
            return Err("TypeScript and Python staged SQLite changed before publication".into());
        }
        published = Some(database);
        Ok(())
    })?;

    let verification = || -> Result<Value, Failure> {
        let database =
            published.ok_or("missing retained TypeScript and Python SQLite generation")?;
        let require_database = || -> Result<(), Failure> {
            checkpointed_database_path(root).map_err(|error| format!("{error:?}"))?;
            if !database.matches(RetainedInput::open(anchor.current_workspace()?, name)?)? {
                return Err(
                    "TypeScript and Python SQLite changed before verification publication".into(),
                );
            }
            Ok(())
        };
        let read_published = || -> Result<Value, Failure> {
            require_database()?;
            let (persisted, raw) =
                read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
            if persisted != metadata {
                return Err(
                    "TypeScript and Python SQLite metadata differs from the analyzed generation"
                        .into(),
                );
            }
            let rows = decode_record_rows(raw, graph_hash)?;
            require_database()?;
            Ok(rows)
        };
        unchanged_git()?;
        layout(root, None, true, false)?;
        unchanged_inputs()?;
        let rows = read_published()?;
        let report = semctx_verify_diff::compute_globs_v2_clean_diff(&[], &rows, inputs.config())?;
        if report["verdict"] != "PASS" {
            return Err("TypeScript and Python clean verification did not pass".into());
        }
        let state_input = json!({
            "before":before.0,"after":before.0,"analyzedSourceHash":before.0["analyzedSourceHash"],
            "verdict":report["verdict"],"recordedAt":at,
        })
        .to_string();
        publish_first_in_workspace_with_stage_if(
            anchor.current_workspace()?,
            &state_input,
            |staging| {
                let validate = || -> Result<(), Failure> {
                    unchanged_git()?;
                    if read_published()? != rows {
                        return Err(
                            "TypeScript and Python SQLite facts changed during verification".into(),
                        );
                    }
                    unchanged_inputs()?;
                    layout(root, Some(Path::new(staging)), true, false)?;
                    require_database()
                };
                validate().map_err(|error| io::Error::other(error.to_string()))
            },
        )?;
        Ok(report)
    };

    Ok(match verification() {
        Ok(report) => {
            payload["verification"] = json!({"recorded":true,"report":report});
            Outcome::Recorded {
                payload,
                destination: root.join(".semctx/verification-state.json"),
                json: as_json,
            }
        }
        Err(error) => Outcome::Rebuilt(error.to_string()),
    })
}
