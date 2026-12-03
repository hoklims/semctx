use super::{
    Baseline, Failure, PreparedGeneration, SourceLayout, capture_empty_recovery_inputs,
    collect_with, prepare_configured_generation, prepare_generation,
    prepare_generation_from_inputs,
};
use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot, SCHEMA_VERSION};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;

#[cfg(windows)]
fn ordinary(entry: &fs::DirEntry) -> std::io::Result<bool> {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    Ok(entry.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

pub(super) fn layout(root: &Path, owned: &[&Path]) -> Result<(), Failure> {
    let workspace = root.join(".semctx");
    if !fs::symlink_metadata(workspace.join("config.json"))?.is_file() {
        return Err("first index requires an ordinary config.json".into());
    }
    for entry in fs::read_dir(workspace)? {
        let entry = entry?;
        if owned.contains(&entry.path().as_path()) {
            continue;
        }
        #[cfg(windows)]
        if !ordinary(&entry)? {
            return Err("first index requires ordinary workspace entries".into());
        }
        let name = entry.file_name();
        if name == "config.json" && entry.file_type()?.is_file() {
            continue;
        }
        if name == "context-packs"
            && entry.file_type()?.is_dir()
            && fs::read_dir(entry.path())?.next().is_none()
        {
            continue;
        }
        return Err("first index requires an empty indexed workspace".into());
    }
    Ok(())
}

struct FirstIndex {
    anchor: FirstIndexWorkspace,
    generation: PreparedGeneration,
    timestamp: String,
    payload: Value,
}

type ConfigCheck<'a> = &'a dyn Fn(&FirstIndexWorkspace) -> std::io::Result<()>;
type SourceRead<'a> = &'a dyn Fn(&str) -> std::io::Result<String>;

#[derive(Clone, Copy, Default)]
struct CaptureChecks<'a> {
    config: Option<ConfigCheck<'a>>,
    source: Option<SourceRead<'a>>,
}

fn revalidate_local(
    generation: &PreparedGeneration,
    anchor: &FirstIndexWorkspace,
    root: &Path,
    checks: CaptureChecks<'_>,
) -> Result<(), Failure> {
    match (checks.config, checks.source) {
        (Some(check), Some(read)) => {
            let files = collect_with(root, generation.layout, |relative, _| Ok(read(relative)?))?;
            generation.revalidate_local_inputs(root, files, || Ok(check(anchor)?))
        }
        (Some(check), None) => generation.revalidate_local_with_config(root, || Ok(check(anchor)?)),
        (None, _) => generation.revalidate_local(root),
    }
}

fn revalidate_generation(
    generation: &PreparedGeneration,
    anchor: &FirstIndexWorkspace,
    root: &Path,
    checks: CaptureChecks<'_>,
) -> Result<(), Failure> {
    if checks.config.is_none() {
        generation.revalidate(root)?;
    } else {
        generation.baseline.revalidate(root)?;
        generation.revalidate_git(root)?;
        revalidate_local(generation, anchor, root, checks)?;
    }
    Ok(())
}

fn publish_index(root: &Path, version: &str) -> Result<FirstIndex, Failure> {
    publish_index_at(
        FirstIndexWorkspace::from_root(root)?,
        version,
        None,
        CaptureChecks::default(),
    )
}

fn publish_index_at(
    anchor: FirstIndexWorkspace,
    version: &str,
    selected_config: Option<(Value, SourceLayout)>,
    checks: CaptureChecks<'_>,
) -> Result<FirstIndex, Failure> {
    if SCHEMA_VERSION != "1" {
        return Err("unsupported SQLite store schema".into());
    }
    layout(anchor.root_path(), &[])?;
    #[cfg(unix)]
    let root = anchor.root_path();
    #[cfg(windows)]
    let canonical_root = semctx_index_publication::canonical_repository_path(anchor.root_path())?;
    #[cfg(windows)]
    let root = canonical_root.as_path();
    let timestamp = OffsetDateTime::now_utc().format(time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    ))?;
    let generation = match selected_config {
        Some((config, layout)) => {
            let baseline = Baseline::Absent;
            baseline.revalidate(root)?;
            if let Some(read) = checks.source {
                let files = collect_with(root, layout, |relative, _| Ok(read(relative)?))?;
                prepare_generation_from_inputs(
                    root, &timestamp, version, baseline, config, layout, files,
                )?
            } else {
                prepare_configured_generation(root, &timestamp, version, baseline, config, layout)?
            }
        }
        None => prepare_generation(root, &timestamp, version)?,
    };
    let rows = &generation.projected["rows"];
    let payload = report(rows, &generation.projected["seal"])?;
    let mut snapshot = rows.clone();
    snapshot["metadata"] = generation.projected["metadata"].clone();
    let snapshot: IndexSnapshot = serde_json::from_value(snapshot)?;
    anchor.publish_first_if(&snapshot, |staging| {
        revalidate_generation(&generation, &anchor, root, checks)?;
        layout(anchor.root_path(), &[staging])?;
        if let Some(check) = checks.config {
            check(&anchor)?;
        }
        Ok(())
    })?;
    Ok(FirstIndex {
        anchor,
        generation,
        timestamp,
        payload,
    })
}

pub fn index_first(root: &Path, version: &str) -> Result<Value, Failure> {
    Ok(publish_index(root, version)?.payload)
}

pub fn index_first_record(root: &Path, version: &str) -> Result<Value, Failure> {
    match record_index(publish_index(root, version)?, CaptureChecks::default()) {
        FirstRecordOutcome::Recorded { payload, .. } => Ok(payload),
        FirstRecordOutcome::IndexPublishedWithoutEvidence(error) => {
            Err(format!("index rebuilt but evidence was not recorded: {error}").into())
        }
    }
}

pub enum FirstRecordOutcome {
    Recorded {
        payload: Value,
        destination: PathBuf,
    },
    IndexPublishedWithoutEvidence(Failure),
}

#[cfg(unix)]
pub fn try_index_first_record(
    anchor: FirstIndexWorkspace,
    config_bytes: &[u8],
    check_config: impl Fn(&FirstIndexWorkspace) -> std::io::Result<()>,
    version: &str,
) -> Option<Result<FirstRecordOutcome, Failure>> {
    let selected_config = super::config_from_bytes(anchor.root_path(), config_bytes).ok()?;
    let checks = CaptureChecks {
        config: Some(&check_config),
        source: None,
    };
    Some(
        publish_index_at(anchor, version, Some(selected_config), checks)
            .map(|index| record_index(index, checks)),
    )
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub fn try_windows_first_record(
    anchor: FirstIndexWorkspace,
    config_bytes: &[u8],
    check_config: impl Fn(&FirstIndexWorkspace) -> std::io::Result<()>,
    read_source: impl Fn(&str) -> std::io::Result<String>,
    version: &str,
) -> Option<Result<FirstRecordOutcome, Failure>> {
    let root = semctx_index_publication::canonical_repository_path(anchor.root_path()).ok()?;
    let selected = super::config_from_bytes(&root, config_bytes).ok()?;
    if selected.1 == SourceLayout::RustTests {
        return None;
    }
    let checks = CaptureChecks {
        config: Some(&check_config),
        source: Some(&read_source),
    };
    Some(
        publish_index_at(anchor, version, Some(selected), checks)
            .map(|index| record_index(index, checks)),
    )
}

fn record_index(mut index: FirstIndex, checks: CaptureChecks<'_>) -> FirstRecordOutcome {
    match verify_and_record(&index, checks) {
        Ok(report) => {
            index.payload["verification"] = json!({"recorded":true,"report":report});
            FirstRecordOutcome::Recorded {
                payload: index.payload,
                destination: index
                    .anchor
                    .root_path()
                    .join(".semctx/verification-state.json"),
            }
        }
        Err(error) => FirstRecordOutcome::IndexPublishedWithoutEvidence(error),
    }
}

fn verify_and_record(index: &FirstIndex, checks: CaptureChecks<'_>) -> Result<Value, Failure> {
    let anchor_root = index.anchor.root_path();
    #[cfg(windows)]
    let canonical_root = semctx_index_publication::canonical_repository_path(anchor_root)?;
    #[cfg(windows)]
    let root = canonical_root.as_path();
    #[cfg(unix)]
    let root = anchor_root;
    let generation = &index.generation;
    let database = anchor_root.join(".semctx/semctx.db");
    #[cfg(windows)]
    let _database_guard = open_checkpointed_database(&database)?;
    revalidate_generation(generation, &index.anchor, root, checks)?;
    layout(anchor_root, &[&database])?;
    let rows = bound_checkpointed_generation(root, &generation.projected)?;
    let source_before = generation.git.state();
    let head = source_before["headCommit"]
        .as_str()
        .ok_or("missing verified head")?;
    let analyzed = semctx_git_observation::git_object_output(
        root,
        &[
            "-c",
            "core.fsmonitor=false",
            "-c",
            "diff.autoRefreshIndex=false",
            "diff",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            head,
            "--",
        ],
        1024 * 1024,
    )?;
    if !analyzed.status.success() || !analyzed.stderr.is_empty() || !analyzed.stdout.is_empty() {
        return Err("unsupported nonempty or unbound verification diff".into());
    }
    let source =
        semctx_verification_state_native::fingerprint_verification_source(head, &analyzed.stdout);
    if generation.projected["rows"]["unresolvedReferences"] != json!([]) {
        return Err("unsupported authored reference scope".into());
    }
    let lifecycle = capture_empty_recovery_inputs(root)?;
    let report = semctx_verify_diff::compute_globs_v2_clean_diff(
        &analyzed.stdout,
        &rows,
        &generation.config,
    )?;
    let after = semctx_verification_state_native::capture_clean_git_state(root)?;
    revalidate_generation(generation, &index.anchor, root, checks)?;
    if capture_empty_recovery_inputs(root)? != lifecycle {
        return Err("semantic inputs changed during verification".into());
    }
    layout(anchor_root, &[&database])?;
    bound_checkpointed_generation(root, &generation.projected)?;
    let state = json!({
        "before":source_before,"after":after,"analyzedSourceHash":source,"recordedAt":index.timestamp,
        "verdict":report["verdict"]
    });
    let revalidate = |staging: &Path| -> Result<(), Failure> {
        revalidate_generation(generation, &index.anchor, root, checks)?;
        layout(anchor_root, &[&database, staging])?;
        bound_checkpointed_generation(root, &generation.projected)?;
        revalidate_local(generation, &index.anchor, root, checks)?;
        if capture_empty_recovery_inputs(root)? != lifecycle {
            return Err("semantic inputs changed during verification state publication".into());
        }
        if let Some(check) = checks.config {
            check(&index.anchor)?;
        }
        Ok(())
    };
    #[cfg(unix)]
    {
        let workspace = index.anchor.current_workspace()?;
        semctx_verification_state_native::publish_first_in_workspace_with_stage_if(
            workspace,
            &state.to_string(),
            |staging| {
                revalidate(&anchor_root.join(".semctx").join(staging))
                    .map_err(|error| std::io::Error::other(error.to_string()))?;
                index.anchor.current_workspace()?;
                Ok(())
            },
        )?;
    }
    #[cfg(windows)]
    semctx_verification_state_native::publish_first_if(
        anchor_root,
        &state.to_string(),
        |staging| revalidate(staging).map_err(|error| std::io::Error::other(error.to_string())),
    )?;
    Ok(report)
}

fn bound_checkpointed_generation(root: &Path, projected: &Value) -> Result<Value, Failure> {
    #[cfg(unix)]
    let (metadata, raw) = semctx_index_snapshot::read_immutable_checkpointed_index(
        root,
        semctx_index_write::read_checkpointed_generation,
    )?;
    #[cfg(windows)]
    let (metadata, raw) = {
        let persisted =
            semctx_index_write::capture_index_generation(&root.join(".semctx/semctx.db"))?;
        (
            persisted.metadata().clone(),
            persisted.raw_repository_rows()?,
        )
    };
    compare_checkpointed_generation(metadata, raw, projected)
}

pub(super) fn compare_checkpointed_generation(
    metadata: std::collections::BTreeMap<String, String>,
    raw: semctx_index_write::IndexRows,
    projected: &Value,
) -> Result<Value, Failure> {
    let mut expected: std::collections::BTreeMap<String, String> =
        serde_json::from_value(projected["metadata"].clone())?;
    for (key, kind) in [("node_count", "nodes"), ("edge_count", "edges")] {
        let count = projected["rows"]["graph"][kind]
            .as_array()
            .ok_or("missing projected repository facts")?
            .len();
        expected.insert(key.to_owned(), count.to_string());
    }
    if metadata != expected {
        return Err("persisted index metadata differs from the published generation".into());
    }
    let rows = semctx_index_snapshot::decode_index_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )?;
    if semctx_index_publication::repository_facts_hash(&rows)?
        != projected["seal"]["repositoryGraphHash"]
    {
        return Err("persisted repository graph does not match the retained projection".into());
    }
    Ok(rows)
}

#[cfg(windows)]
fn open_checkpointed_database(path: &Path) -> std::io::Result<fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(std::io::Error::other(
            "expected an ordinary retained SQLite index",
        ));
    }
    Ok(file)
}

fn count_by_kind(entries: &[Value]) -> Result<Map<String, Value>, Failure> {
    let mut counts = Map::new();
    for entry in entries {
        let kind = entry["kind"].as_str().ok_or("missing projected kind")?;
        let count = counts.get(kind).and_then(Value::as_u64).unwrap_or_default();
        counts.insert(kind.to_owned(), json!(count + 1));
    }
    Ok(counts)
}

pub(super) fn report(rows: &Value, seal: &Value) -> Result<Value, Failure> {
    let nodes = rows["graph"]["nodes"].as_array().ok_or("missing nodes")?;
    let edges = rows["graph"]["edges"].as_array().ok_or("missing edges")?;
    let evidence = rows["evidence"].as_array().ok_or("missing evidence")?;
    let claims = rows["claims"].as_array().ok_or("missing claims")?;
    Ok(json!({
        "indexed":true,"nodes":nodes.len(),"edges":edges.len(),"evidence":evidence.len(),
        "claims":claims.len(),"nodeKinds":count_by_kind(nodes)?,"claimKinds":count_by_kind(claims)?,
        "unresolvedReferences":rows["unresolvedReferences"],"freshnessSeal":seal,
        "parallelism":{"requested":1,"used":1,"mode":"single"},
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn fixture() -> Result<tempfile::TempDir, Failure> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("fixture");
        fs::create_dir(&root)?;
        fs::create_dir(root.join(".semctx"))?;
        fs::create_dir(root.join("src"))?;
        fs::write(root.join(".gitignore"), ".semctx/\ntarget/\n")?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"ledger\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        fs::write(root.join("src/lib.rs"), "pub fn amount() -> u64 { 1 }\n")?;
        let mut config: Value = serde_json::from_str(include_str!(
            "../../../../packages/core/src/config-defaults-v1.json"
        ))?;
        config["version"] = json!(2);
        config["selectionMode"] = json!("globs-v1");
        config["repositoryRoot"] = json!(root);
        config["include"] = json!(["src/**/*.rs"]);
        config["exclude"] = json!(["**/target/**"]);
        config["languages"] = json!({"rust":"on"});
        fs::write(root.join(".semctx/config.json"), config.to_string())?;
        for args in [
            &["init", "-q"][..],
            &["config", "core.autocrlf", "false"],
            &["add", "--force", ".gitignore", "Cargo.toml", "src/lib.rs"],
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "source",
            ],
        ] {
            let output = Command::new("git").current_dir(&root).args(args).output()?;
            assert!(output.status.success(), "{output:?}");
        }
        Ok(directory)
    }

    #[test]
    fn records_verification_from_an_unchanged_checkpoint() -> Result<(), Failure> {
        let directory = fixture()?;
        let root =
            semctx_index_publication::canonical_repository_path(&directory.path().join("fixture"))?;
        let db = root.join(".semctx/semctx.db");
        let index = publish_index(&root, "semctx-test")?;
        let checkpoint = fs::read(&db)?;
        let report = verify_and_record(&index, CaptureChecks::default())?;
        let state: Value =
            serde_json::from_slice(&fs::read(root.join(".semctx/verification-state.json"))?)?;
        assert_eq!(report["verdict"], "PASS");
        assert_eq!(state["verdict"], "PASS");
        assert_eq!(fs::read(db)?, checkpoint);
        Ok(())
    }

    #[test]
    fn refuses_changed_standalone_metadata_after_the_checkpoint_is_published() -> Result<(), Failure>
    {
        let directory = fixture()?;
        let root =
            semctx_index_publication::canonical_repository_path(&directory.path().join("fixture"))?;
        let db = root.join(".semctx/semctx.db");
        let v3 = root.join(".semctx/verification-state.json");
        let index = publish_index(&root, "semctx-test")?;
        let rows = bound_checkpointed_generation(&root, &index.generation.projected)?;
        assert_eq!(
            semctx_index_publication::repository_facts_hash(&rows)?,
            index.generation.projected["seal"]["repositoryGraphHash"]
        );
        {
            let connection = rusqlite::Connection::open(&db)?;
            let changed =
                connection.execute("UPDATE meta SET value = '999' WHERE key = 'node_count'", [])?;
            assert_eq!(changed, 1);
        }
        let changed = fs::read(&db)?;
        let error = verify_and_record(&index, CaptureChecks::default()).unwrap_err();
        assert!(
            error.to_string().contains("persisted index metadata"),
            "{error}"
        );
        assert_eq!(fs::read(db)?, changed);
        assert!(!v3.exists());
        Ok(())
    }

    #[test]
    fn refuses_changed_rows_after_the_checkpoint_is_published() -> Result<(), Failure> {
        let directory = fixture()?;
        let root =
            semctx_index_publication::canonical_repository_path(&directory.path().join("fixture"))?;
        let db = root.join(".semctx/semctx.db");
        let v3 = root.join(".semctx/verification-state.json");
        let index = publish_index(&root, "semctx-test")?;
        #[cfg(windows)]
        {
            let bytes = fs::read(&db)?;
            let writer = fs::OpenOptions::new().write(true).open(&db)?;
            let error = verify_and_record(&index, CaptureChecks::default()).unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<std::io::Error>()
                    .and_then(std::io::Error::raw_os_error),
                Some(32)
            );
            drop(writer);
            assert_eq!(fs::read(&db)?, bytes);
            assert!(!v3.exists());
        }
        {
            let connection = rusqlite::Connection::open(&db)?;
            connection.execute(
                "UPDATE nodes SET name = 'changed' WHERE kind = 'repository'",
                [],
            )?;
        }
        let changed = fs::read(&db)?;
        let error = verify_and_record(&index, CaptureChecks::default()).unwrap_err();
        assert!(
            error.to_string().contains("persisted repository graph"),
            "{error}"
        );
        assert_eq!(fs::read(db)?, changed);
        assert!(!v3.exists());
        Ok(())
    }
    #[cfg(unix)]
    #[test]
    fn refuses_same_inode_mutation_after_staged_evidence_readback() -> Result<(), Failure> {
        use std::{cell::Cell, os::unix::fs::MetadataExt};

        let directory = fixture()?;
        let root =
            semctx_index_publication::canonical_repository_path(&directory.path().join("fixture"))?;
        let workspace = root.join(".semctx");
        let database_path = workspace.join("semctx.db");
        let state_path = workspace.join("verification-state.json");
        index_first_record(&root, "semctx-test")?;
        let old_state = fs::read(&state_path)?;
        let database = fs::File::open(&database_path)?;
        let anchor = FirstIndexWorkspace::from_root(&root)?;
        let config = fs::read(workspace.join("config.json"))?;
        let staged_checks = Cell::new(0);
        let evidence_staged = || -> std::io::Result<bool> {
            for entry in fs::read_dir(&workspace)? {
                if entry?
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".verification-state-")
                {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        let check_config = || -> std::io::Result<()> {
            if evidence_staged()? {
                staged_checks.set(staged_checks.get() + 1);
                if staged_checks.get() == 3 {
                    let sqlite = rusqlite::Connection::open(&database_path)
                        .map_err(std::io::Error::other)?;
                    assert_eq!(
                        sqlite
                            .execute("UPDATE meta SET value = '999' WHERE key = 'node_count'", [])
                            .map_err(std::io::Error::other)?,
                        1
                    );
                }
            }
            Ok(())
        };
        let result = crate::try_repeat_same_head(
            &anchor,
            &database,
            &config,
            check_config,
            "semctx-test",
            |_| true,
        )
        .ok_or("repeat did not select the fixture")??;
        let FirstRecordOutcome::IndexPublishedWithoutEvidence(error) = result else {
            panic!("expected the SQLite commit without replacement evidence");
        };
        assert_eq!(staged_checks.get(), 3);
        assert!(
            error
                .to_string()
                .contains("Rust inputs or index changed before evidence replacement"),
            "{error}"
        );
        assert_eq!(
            fs::metadata(&database_path)?.ino(),
            database.metadata()?.ino()
        );
        assert_eq!(fs::read(state_path)?, old_state);
        assert!(!evidence_staged()?);
        for sidecar in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
            assert!(!workspace.join(sidecar).exists());
        }
        let sqlite = rusqlite::Connection::open(&database_path)?;
        let count = sqlite.query_row(
            "SELECT value FROM meta WHERE key = 'node_count'",
            [],
            |row| row.get::<_, String>(0),
        )?;
        assert_eq!(count, "999");
        Ok(())
    }
}
