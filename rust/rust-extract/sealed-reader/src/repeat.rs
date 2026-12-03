use super::{
    Baseline, Failure, FirstRecordOutcome, PreparedGeneration, SourceLayout, config_from_bytes,
    first, prepare_configured_generation,
};
use semctx_index_publication::EmptySemanticRead;
use semctx_index_snapshot::read_immutable_checkpointed_index;
use semctx_index_write::{
    FirstIndexWorkspace, IndexGeneration, IndexSnapshot, read_checkpointed_generation_for_replace,
};
use semctx_verification_state_native::{capture_baseline, replace_baseline_if};
use serde_json::{Value, json};
use std::fs::{File, Metadata, symlink_metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use time::OffsetDateTime;

pub fn try_repeat_same_head(
    anchor: &FirstIndexWorkspace,
    database: &File,
    config_bytes: &[u8],
    check_config: impl Fn() -> io::Result<()>,
    version: &str,
    validate_time: impl FnOnce(&str) -> bool,
) -> Option<Result<FirstRecordOutcome, Failure>> {
    let (config, layout) = config_from_bytes(anchor.root_path(), config_bytes).ok()?;
    if layout == SourceLayout::RustTests {
        return None;
    }
    Some(repeat(
        anchor,
        database,
        config,
        layout,
        check_config,
        version,
        validate_time,
    ))
}

fn repeat(
    anchor: &FirstIndexWorkspace,
    database: &File,
    config: Value,
    layout: SourceLayout,
    check_config: impl Fn() -> io::Result<()>,
    version: &str,
    validate_time: impl FnOnce(&str) -> bool,
) -> Result<FirstRecordOutcome, Failure> {
    let root = anchor.root_path();
    let index_path = root.join(".semctx/semctx.db");
    let state_path = root.join(".semctx/verification-state.json");
    let journal = root.join(".semctx/semctx.db-journal");
    first::layout(root, &[&index_path, &state_path])?;
    let semantic = EmptySemanticRead::observe_at(anchor.current_workspace()?)
        .map_err(|_| "unsupported Rust semantic inputs")?;
    let baseline = capture_baseline(root)?;
    let previous = read_checkpoint(anchor, database)?;
    let indexed_at = previous
        .metadata()
        .get("indexed_at")
        .ok_or("missing prior Rust index timestamp")?;
    if !validate_time(indexed_at) {
        return Err("unsupported prior Rust index timestamp".into());
    }
    let prior = prepare_configured_generation(
        root,
        indexed_at,
        version,
        Baseline::Recorded(baseline),
        config.clone(),
        layout,
    )?;
    let require_current = |generation: &PreparedGeneration| -> Result<_, Failure> {
        let git = generation.revalidate_git(root)?;
        generation.revalidate_local_with_config(root, || Ok(check_config()?))?;
        if !semantic.still_matches_at(anchor.current_workspace()?) {
            return Err("Rust semantic inputs changed during replacement".into());
        }
        check_config()?;
        database_stamp(anchor, database)?;
        Ok(git)
    };
    let rows = check_generation(&previous, &prior)?;
    let git = require_current(&prior)?;
    let report = prior
        .verify_baseline(&rows, &git, indexed_at)?
        .ok_or("missing verified prior Rust report")?;
    if report["verdict"] != "PASS" || report["changedFiles"] != json!([]) {
        return Err("unsupported prior Rust verification verdict".into());
    }
    let captured_at = OffsetDateTime::now_utc().format(time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    ))?;
    let next =
        prepare_configured_generation(root, &captured_at, version, prior.baseline, config, layout)?;
    if next.git != git {
        return Err("Rust inputs changed before index replacement".into());
    }
    let mut payload = first::report(&next.projected["rows"], &next.projected["seal"])?;
    let mut data = next.projected["rows"].clone();
    data["metadata"] = next.projected["metadata"].clone();
    data["metadata"]
        .as_object_mut()
        .ok_or("missing Rust replacement metadata")?
        .remove("schema_version");
    let replacement: IndexSnapshot = serde_json::from_value(data)?;
    let Baseline::Recorded(baseline) = &next.baseline else {
        return Err("missing Rust replacement baseline".into());
    };
    require_current(&next)?;
    require_no_wal(root)?;
    require_absent(&journal)?;
    anchor.replace_existing_if(&previous, &replacement, || {
        let journal_before = ordinary_file_stamp(&journal)?;
        require_current(&next)?;
        require_no_wal(root)?;
        if ordinary_file_stamp(&journal)? != journal_before {
            return Err("Rust replacement rollback journal changed".into());
        }
        Ok(())
    })?;
    let verification = || -> Result<Value, Failure> {
        let published_stamp = database_stamp(anchor, database)?;
        let rows = check_generation(&read_checkpoint(anchor, database)?, &next)?;
        let observed = require_current(&next)?;
        if database_stamp(anchor, database)? != published_stamp {
            return Err("published Rust index changed before verification".into());
        }
        let report = semctx_verify_diff::compute_globs_v2_clean_diff(&[], &rows, &next.config)?;
        if report["verdict"] != "PASS" || report["changedFiles"] != json!([]) {
            return Err("unsupported new Rust verification verdict".into());
        }
        let state = json!({
            "before": git.state(), "after": observed.state(),
            "analyzedSourceHash": git.state()["analyzedSourceHash"],
            "recordedAt": captured_at, "verdict": report["verdict"],
        });
        replace_baseline_if(root, baseline, &state.to_string(), || {
            let fence = || -> Result<(), Failure> {
                require_current(&next)?;
                if database_stamp(anchor, database)? != published_stamp {
                    return Err("published Rust index changed before evidence replacement".into());
                }
                check_generation(&read_checkpoint(anchor, database)?, &next)?;
                next.revalidate_local_with_config(root, || Ok(check_config()?))?;
                if !semantic.still_matches_at(anchor.current_workspace()?)
                    || database_stamp(anchor, database)? != published_stamp
                {
                    return Err("Rust inputs or index changed before evidence replacement".into());
                }
                check_config()?;
                require_no_wal(root)?;
                require_absent(&journal)?;
                Ok(())
            };
            fence().map_err(|error| io::Error::other(error.to_string()))
        })?;
        Ok(report)
    };
    Ok(match verification() {
        Ok(report) => {
            payload["verification"] = json!({"recorded":true,"report":report});
            FirstRecordOutcome::Recorded {
                payload,
                destination: state_path,
            }
        }
        Err(error) => FirstRecordOutcome::IndexPublishedWithoutEvidence(error),
    })
}

fn check_generation(
    generation: &IndexGeneration,
    expected: &PreparedGeneration,
) -> Result<Value, Failure> {
    first::compare_checkpointed_generation(
        generation.metadata().clone(),
        generation.raw_repository_rows()?,
        &expected.projected,
    )
}

fn read_checkpoint(
    anchor: &FirstIndexWorkspace,
    database: &File,
) -> Result<IndexGeneration, Failure> {
    let root = anchor.root_path();
    let checkpoint = || -> Result<_, Failure> {
        require_no_wal(root)?;
        require_absent(&root.join(".semctx/semctx.db-journal"))?;
        database_stamp(anchor, database)
    };
    let before = checkpoint()?;
    let generation =
        read_immutable_checkpointed_index(root, read_checkpointed_generation_for_replace)?;
    if checkpoint()? != before {
        return Err("Rust index changed during checkpoint observation".into());
    }
    Ok(generation)
}

#[derive(PartialEq, Eq)]
struct Stamp(u64, u64, u64, i64, i64, i64, i64);

fn file_stamp(metadata: Metadata) -> Result<Stamp, Failure> {
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err("expected ordinary Rust index file".into());
    }
    Ok(Stamp(
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    ))
}

fn ordinary_file_stamp(path: &Path) -> Result<Stamp, Failure> {
    file_stamp(symlink_metadata(path)?)
}

fn database_stamp(anchor: &FirstIndexWorkspace, original: &File) -> Result<Stamp, Failure> {
    anchor.current_workspace()?;
    let held = file_stamp(original.metadata()?)?;
    let named = ordinary_file_stamp(&anchor.root_path().join(".semctx/semctx.db"))?;
    if held != named {
        return Err("Rust index identity changed during replacement".into());
    }
    Ok(held)
}

fn require_no_wal(root: &Path) -> io::Result<()> {
    require_absent(&root.join(".semctx/semctx.db-wal"))?;
    require_absent(&root.join(".semctx/semctx.db-shm"))
}

fn require_absent(path: &Path) -> io::Result<()> {
    match symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::other("unexpected Rust SQLite sidecar")),
    }
}
