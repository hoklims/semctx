#[cfg(unix)]
use super::config_from_bytes;
use super::{
    Baseline, Failure, FirstRecordOutcome, PreparedGeneration, SourceLayout, collect_with, first,
    prepare_configured_generation, prepare_generation_from_inputs,
};
#[cfg(unix)]
use semctx_index_publication::EmptySemanticRead;
#[cfg(unix)]
use semctx_index_snapshot::read_immutable_checkpointed_index;
#[cfg(windows)]
use semctx_index_write::capture_index_generation;
#[cfg(unix)]
use semctx_index_write::read_checkpointed_generation_for_replace;
use semctx_index_write::{FirstIndexWorkspace, IndexGeneration, IndexSnapshot};
#[cfg(unix)]
use semctx_verification_state_native::capture_baseline;
use semctx_verification_state_native::replace_baseline_if;
use serde_json::{Value, json};
use std::fs::symlink_metadata;
#[cfg(unix)]
use std::fs::{File, Metadata};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use time::OffsetDateTime;

#[cfg(unix)]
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
    let index = anchor.root_path().join(".semctx").join("semctx.db");
    Some(repeat(
        anchor,
        (config, layout),
        version,
        validate_time,
        &check_config,
        None,
        |path| {
            if path == index.as_path() {
                database_stamp(anchor, database)
            } else {
                ordinary_file_stamp(path)
            }
        },
    ))
}

#[cfg(windows)]
pub fn try_windows_repeat_same_head<S: Eq>(
    anchor: &FirstIndexWorkspace,
    config_bytes: &[u8],
    check_config: impl Fn() -> io::Result<()>,
    read_source: impl Fn(&str) -> io::Result<String>,
    stamp: impl Fn(&Path) -> io::Result<S>,
    version: &str,
    validate_time: impl FnOnce(&str) -> bool,
) -> Option<Result<FirstRecordOutcome, Failure>> {
    let root = semctx_index_publication::canonical_repository_path(anchor.root_path()).ok()?;
    let selected = super::windows_ordinary_config_from_bytes(&root, config_bytes)?;
    if selected.1 != SourceLayout::Rust {
        return None;
    }
    Some(repeat(
        anchor,
        selected,
        version,
        validate_time,
        &check_config,
        Some(&read_source),
        |path| Ok(stamp(path)?),
    ))
}

type ReadSource<'a> = &'a dyn Fn(&str) -> io::Result<String>;

fn repeat<S: Eq>(
    anchor: &FirstIndexWorkspace,
    (config, layout): (Value, SourceLayout),
    version: &str,
    validate_time: impl FnOnce(&str) -> bool,
    check_config: &dyn Fn() -> io::Result<()>,
    read_source: Option<ReadSource<'_>>,
    stamp: impl Fn(&Path) -> Result<S, Failure>,
) -> Result<FirstRecordOutcome, Failure> {
    #[cfg(windows)]
    let canonical_root = semctx_index_publication::canonical_repository_path(anchor.root_path())?;
    #[cfg(windows)]
    let root = canonical_root.as_path();
    #[cfg(unix)]
    let root = anchor.root_path();
    let workspace = root.join(".semctx");
    let index_path = workspace.join("semctx.db");
    let state_path = workspace.join("verification-state.json");
    let journal = workspace.join("semctx.db-journal");
    first::layout(root, &[&index_path, &state_path])?;
    #[cfg(unix)]
    let semantic = EmptySemanticRead::observe_at(anchor.current_workspace()?)
        .map_err(|_| "unsupported Rust semantic inputs")?;
    let check_local = |generation: &PreparedGeneration| -> Result<(), Failure> {
        let config = || Ok(check_config()?);
        if let Some(read) = read_source {
            generation.revalidate_local_inputs(
                root,
                collect_with(root, layout, |relative, _| Ok(read(relative)?))?,
                config,
            )?;
        } else {
            generation.revalidate_local_with_config(root, config)?;
        }
        Ok(())
    };
    let prepare = |time: &str, baseline| match read_source {
        Some(read) => prepare_generation_from_inputs(
            root,
            time,
            version,
            baseline,
            config.clone(),
            layout,
            collect_with(root, layout, |relative, _| Ok(read(relative)?))?,
        ),
        None => {
            prepare_configured_generation(root, time, version, baseline, config.clone(), layout)
        }
    };
    #[cfg(unix)]
    let baseline = Baseline::Recorded(capture_baseline(root)?);
    #[cfg(windows)]
    let baseline = Baseline::capture(root)?;
    let previous = read_checkpoint(root, &index_path, &stamp)?;
    let indexed_at = previous
        .metadata()
        .get("indexed_at")
        .ok_or("missing prior Rust index timestamp")?;
    if !validate_time(indexed_at) {
        return Err("unsupported prior Rust index timestamp".into());
    }
    let prior = prepare(indexed_at, baseline)?;
    let require_current = |generation: &PreparedGeneration| -> Result<_, Failure> {
        let git = generation.revalidate_git(root)?;
        check_local(generation)?;
        #[cfg(unix)]
        if !semantic.still_matches_at(anchor.current_workspace()?) {
            return Err("Rust semantic inputs changed during replacement".into());
        }
        check_config()?;
        stamp(&index_path)?;
        Ok(git)
    };
    let rows = check_generation(&previous, &prior)?;
    let git = require_current(&prior)?;
    match prior.verify_baseline(&rows, &git, indexed_at)? {
        Some(report) if report["verdict"] == "PASS" && report["changedFiles"] == json!([]) => {}
        Some(_) => return Err("unsupported prior Rust verification verdict".into()),
        #[cfg(unix)]
        None => return Err("missing verified prior Rust report".into()),
        #[cfg(windows)]
        None => {}
    }
    let captured_at = OffsetDateTime::now_utc().format(time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    ))?;
    let next = prepare(&captured_at, prior.baseline)?;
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
    #[cfg(unix)]
    let Baseline::Recorded(baseline) = &next.baseline else {
        return Err("missing Rust replacement baseline".into());
    };
    require_current(&next)?;
    require_no_wal(root)?;
    require_absent(&journal)?;
    anchor.replace_existing_if(&previous, &replacement, || {
        let journal_before = stamp(&journal)?;
        require_current(&next)?;
        require_no_wal(root)?;
        if stamp(&journal)? != journal_before {
            return Err("Rust replacement rollback journal changed".into());
        }
        #[cfg(windows)]
        if matches!(&next.baseline, Baseline::Absent) {
            next.baseline.revalidate(root)?;
        }
        Ok(())
    })?;
    let verification = || -> Result<Value, Failure> {
        #[cfg(windows)]
        let _held_postimage = first::open_checkpointed_database(&index_path)?;
        let published_stamp = stamp(&index_path)?;
        let rows = check_generation(&read_checkpoint(root, &index_path, &stamp)?, &next)?;
        let observed = require_current(&next)?;
        if stamp(&index_path)? != published_stamp {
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
        let fence = || -> Result<(), Failure> {
            require_current(&next)?;
            if stamp(&index_path)? != published_stamp {
                return Err("published Rust index changed before evidence replacement".into());
            }
            check_generation(&read_checkpoint(root, &index_path, &stamp)?, &next)?;
            check_local(&next)?;
            #[cfg(unix)]
            if !semantic.still_matches_at(anchor.current_workspace()?)
                || stamp(&index_path)? != published_stamp
            {
                return Err("Rust inputs or index changed before evidence replacement".into());
            }
            check_config()?;
            #[cfg(unix)]
            {
                require_no_wal(root)?;
                require_absent(&journal)?;
            }
            #[cfg(windows)]
            require_windows_postimage(root, &index_path, &journal, &published_stamp, &stamp)?;
            Ok(())
        };
        let validate = || fence().map_err(|error| io::Error::other(error.to_string()));
        let serialized = state.to_string();
        #[cfg(unix)]
        replace_baseline_if(root, baseline, &serialized, validate)?;
        #[cfg(windows)]
        match &next.baseline {
            Baseline::Recorded(baseline) => {
                replace_baseline_if(root, baseline, &serialized, validate)?
            }
            Baseline::Absent => {
                let anchor_root = anchor.root_path();
                let anchor_db = anchor_root.join(".semctx").join("semctx.db");
                semctx_verification_state_native::publish_first_if(
                    anchor_root,
                    &serialized,
                    |stage| {
                        first::layout(anchor_root, &[&anchor_db, stage])
                            .map_err(|error| io::Error::other(error.to_string()))?;
                        validate()
                    },
                )?;
            }
        }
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

#[cfg(windows)]
fn require_windows_postimage<S: Eq>(
    root: &Path,
    database: &Path,
    journal: &Path,
    published_stamp: &S,
    stamp: impl FnOnce(&Path) -> Result<S, Failure>,
) -> Result<(), Failure> {
    if stamp(database)? != *published_stamp {
        return Err("Rust inputs or index changed before evidence replacement".into());
    }
    require_no_wal(root)?;
    require_absent(journal)?;
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
fn windows_repeat_checks_all_sidecars_after_the_final_postimage_stamp() -> Result<(), Failure> {
    use std::fs;

    let fixture = tempfile::tempdir()?;
    let root = fixture.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let database = workspace.join("semctx.db");
    let journal = workspace.join("semctx.db-journal");
    require_windows_postimage(root, &database, &journal, &(), |_| Ok(()))?;
    for name in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
        let sidecar = workspace.join(name);
        let refusal = require_windows_postimage(root, &database, &journal, &(), |named| {
            assert_eq!(named, database);
            assert!(!sidecar.exists());
            fs::write(&sidecar, "late sibling")?;
            Ok(())
        })
        .expect_err("the final stamp exposed a new SQLite sidecar");
        assert_eq!(
            refusal.to_string(),
            "unexpected Rust SQLite sidecar",
            "{name}"
        );
        assert_eq!(fs::read_to_string(&sidecar)?, "late sibling");
        fs::remove_file(sidecar)?;
    }
    Ok(())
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

fn read_checkpoint<S: Eq>(
    root: &Path,
    path: &Path,
    stamp: &impl Fn(&Path) -> Result<S, Failure>,
) -> Result<IndexGeneration, Failure> {
    let checkpoint = || -> Result<_, Failure> {
        require_no_wal(root)?;
        require_absent(&root.join(".semctx").join("semctx.db-journal"))?;
        stamp(path)
    };
    let before = checkpoint()?;
    #[cfg(unix)]
    let generation =
        read_immutable_checkpointed_index(root, read_checkpointed_generation_for_replace)?;
    #[cfg(windows)]
    let generation = capture_index_generation(path)?;
    if checkpoint()? != before {
        return Err("Rust index changed during checkpoint observation".into());
    }
    Ok(generation)
}

#[cfg(unix)]
#[derive(PartialEq, Eq)]
struct Stamp(u64, u64, u64, i64, i64, i64, i64);

#[cfg(unix)]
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

#[cfg(unix)]
fn ordinary_file_stamp(path: &Path) -> Result<Stamp, Failure> {
    file_stamp(symlink_metadata(path)?)
}

#[cfg(unix)]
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
    require_absent(&root.join(".semctx").join("semctx.db-wal"))?;
    require_absent(&root.join(".semctx").join("semctx.db-shm"))
}

fn require_absent(path: &Path) -> io::Result<()> {
    match symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::other("unexpected Rust SQLite sidecar")),
    }
}
