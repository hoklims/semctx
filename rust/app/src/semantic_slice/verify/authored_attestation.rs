use super::{
    ObservedModel, PlanningObservation, admitted_semantics, baseline_missing,
    capture_authored_sql_inputs, index_read,
};
#[cfg(unix)]
use crate::anchored_local_read::{RetainedInput, same_snapshot};
use crate::index_read::ControlAttestationSqlObservation;
#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, openat, statat};
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use serde_json::{Value, json};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::fd::{BorrowedFd, OwnedFd};
use std::path::Path;

#[cfg(windows)]
mod windows;

const CONTROL: &str = "control_index_snapshot_v1";
const ATTESTATIONS: &str = "control_attestation_index_v1";

#[cfg(unix)]
struct HeldDatabase {
    file: OwnedFd,
    stamp: Stat,
}

#[cfg(unix)]
impl HeldDatabase {
    fn open(workspace: BorrowedFd<'_>) -> Option<Self> {
        let file = openat(
            workspace,
            "semctx.db",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let stamp = fstat(&file).ok()?;
        if FileType::from_raw_mode(stamp.st_mode) != FileType::RegularFile || stamp.st_nlink != 1 {
            return None;
        }
        let held = Self { file, stamp };
        held.still_matches(workspace).then_some(held)
    }

    fn still_matches(&self, workspace: BorrowedFd<'_>) -> bool {
        fstat(&self.file).is_ok_and(|held| same_snapshot(&self.stamp, &held))
            && statat(workspace, "semctx.db", AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|named| same_snapshot(&self.stamp, &named))
    }
}

#[derive(PartialEq)]
struct Generation {
    metadata: BTreeMap<String, String>,
    facts: Value,
}

impl Generation {
    fn read(root: &Path) -> Option<Self> {
        #[cfg(unix)]
        let read = semctx_index_snapshot::read_immutable_checkpointed_index;
        #[cfg(windows)]
        let read = semctx_index_snapshot::read_held_immutable_index;
        let (metadata, raw) = read(root, read_checkpointed_generation).ok()?;
        let facts = semctx_index_snapshot::decode_sql_fact_rows(
            raw.nodes,
            raw.edges,
            raw.evidence,
            raw.claims,
        )
        .ok()?;
        Some(Self { metadata, facts })
    }
}

fn split_attestation_metadata(
    metadata: &BTreeMap<String, String>,
) -> Option<(BTreeMap<String, String>, String, String)> {
    let mut regular = metadata.clone();
    let attestation = regular.remove(ATTESTATIONS)?;
    let mut control: Value = serde_json::from_str(regular.get(CONTROL)?).ok()?;
    if control["schemaVersion"] != 2 {
        return None;
    }
    let field = control.as_object_mut()?.get_mut("attestationSetHash")?;
    let hash = field.as_str()?.strip_prefix("sha256:")?;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let set_hash = field.as_str()?.to_owned();
    *field = Value::Null;
    regular.insert(CONTROL.to_owned(), control.to_string());
    Some((regular, set_hash, attestation))
}

type Composition = (PlanningObservation, ControlAttestationSqlObservation);

pub(crate) fn observe(root: &Path) -> Option<Composition> {
    observe_after_final_read(root, || {})
}

fn observe_after_final_read(root: &Path, after_read: impl FnOnce()) -> Option<Composition> {
    let anchor = FirstIndexWorkspace::from_root(root).ok()?;
    let root = anchor.root_path();
    #[cfg(unix)]
    let (config, database) = {
        let workspace = anchor.current_workspace().ok()?;
        (
            RetainedInput::open(workspace, OsStr::new("config.json")).ok()?,
            HeldDatabase::open(workspace)?,
        )
    };
    #[cfg(windows)]
    let workspace = windows::Workspace::hold(root)?;
    let original = Generation::read(root)?;
    #[cfg(unix)]
    if !database.still_matches(anchor.current_workspace().ok()?) {
        return None;
    }
    if !baseline_missing(root) {
        return None;
    }

    let model = ObservedModel::read(root).ok()?;
    let change_id = model.active_change()?["id"].as_str()?.to_owned();
    let (versioned, authored) = admitted_semantics(&model, &change_id, "active")?;
    if authored["provenance"] != "author" || authored["status"] != "tested" {
        return None;
    }
    let (git, capture) = capture_authored_sql_inputs(root, &model.inputs, &versioned)?;
    #[cfg(windows)]
    let sources = workspace.hold_sources(&model.inputs, &capture)?;
    #[cfg(unix)]
    let config_bytes = &config.bytes;
    #[cfg(windows)]
    let config_bytes = &workspace.config_bytes;
    let semctx_config_projection::ConfigProjection::Parsed(projected) =
        semctx_config_projection::project_config(std::str::from_utf8(config_bytes).ok()?)
    else {
        return None;
    };
    let mut projected = projected.into_json();
    projected["repositoryRoot"] = json!(root.to_str()?);
    if capture["config"] != projected {
        return None;
    }

    let (regular_metadata, set_hash, attestation) = split_attestation_metadata(&original.metadata)?;
    let control: Value = serde_json::from_str(regular_metadata.get(CONTROL)?).ok()?;
    let captured_at = control["capturedAt"]
        .as_str()
        .filter(|at| index_read::canonical_recorded_time(at))?;
    let expected = semctx_sql_index::reconstruct_authored_clean_index(
        root,
        &capture,
        captured_at,
        &index_read::tool_version()?,
        &versioned,
    )
    .ok()?;
    let mut expected_metadata = expected.metadata;
    expected_metadata.insert(
        "schema_version".to_owned(),
        semctx_index_write::SCHEMA_VERSION.to_owned(),
    );
    for (field, kind) in [("node_count", "nodes"), ("edge_count", "edges")] {
        expected_metadata.insert(
            field.to_owned(),
            expected.rows["graph"][kind].as_array()?.len().to_string(),
        );
    }
    if expected_metadata != regular_metadata
        || semctx_index_publication::repository_facts_hash(&original.facts).ok()?
            != expected.seal["repositoryGraphHash"]
        || git.0["headCommit"] != expected.seal["indexedHeadCommit"]
    {
        return None;
    }
    let status = index_read::status_report(expected.seal).ok()?;
    if status["verdict"] != "FRESH" || status["canRunHighRiskControl"] != true {
        return None;
    }

    if semctx_verification_state_native::capture_recordable_git_observation(root).ok()? != git
        || semctx_sql_index::capture(root).ok()? != capture
        || Generation::read(root)? != original
    {
        return None;
    }
    after_read();
    if semctx_sql_index::revalidate_setup_inputs(root, &capture).is_err()
        || !model.still_matches(root)
        || !baseline_missing(root)
    {
        return None;
    }
    #[cfg(unix)]
    if !config
        .matches(
            RetainedInput::open(anchor.current_workspace().ok()?, OsStr::new("config.json"))
                .ok()?,
        )
        .ok()?
        || semctx_index_snapshot::checkpointed_database_path(root).is_err()
        || !database.still_matches(anchor.current_workspace().ok()?)
    {
        return None;
    }
    #[cfg(windows)]
    if !workspace.still_matches(&sources) {
        return None;
    }
    let evidence = expected.rows["evidence"].clone();
    Some((
        PlanningObservation {
            change_id,
            evidence: authored,
            rows: expected.rows,
            status: status.clone(),
        },
        ControlAttestationSqlObservation {
            status,
            attestation_set_hash: Some(set_hash),
            attestation_index: Some(attestation),
            evidence,
        },
    ))
}

#[cfg(test)]
#[test]
fn separates_only_the_attestation_fields_from_the_captured_generation() {
    let hash = format!("sha256:{}", "a".repeat(64));
    let before = BTreeMap::from([
        (
            CONTROL.to_owned(),
            json!({"schemaVersion":2,"attestationSetHash":null,"capturedAt":"fixed"}).to_string(),
        ),
        ("indexed_at".to_owned(), "fixed".to_owned()),
    ]);
    let mut with = before.clone();
    assert!(split_attestation_metadata(&with).is_none());
    with.insert(ATTESTATIONS.to_owned(), "retained".to_owned());
    assert!(split_attestation_metadata(&with).is_none());
    with.insert(
        CONTROL.to_owned(),
        json!({"schemaVersion":2,"attestationSetHash":hash,"capturedAt":"fixed"}).to_string(),
    );
    assert_eq!(
        split_attestation_metadata(&with),
        Some((before.clone(), hash.clone(), "retained".into()))
    );
    with.insert("indexed_at".into(), "different".into());
    assert_ne!(split_attestation_metadata(&with).unwrap().0, before);
    with.insert(ATTESTATIONS.into(), "different".into());
    assert_ne!(split_attestation_metadata(&with).unwrap().2, "retained");
}

#[cfg(all(test, unix))]
#[test]
fn held_database_refuses_a_later_replacement_with_identical_bytes() {
    use std::{fs, os::fd::AsFd};
    let temp = tempfile::tempdir().unwrap();
    let directory = fs::File::open(temp.path()).unwrap();
    let index = temp.path().join("semctx.db");
    fs::write(&index, b"recorded bytes").unwrap();
    let held = HeldDatabase::open(directory.as_fd()).unwrap();
    let next = temp.path().join("replacement");
    fs::write(&next, b"recorded bytes").unwrap();
    fs::rename(next, index).unwrap();
    assert!(!held.still_matches(directory.as_fd()));
}

#[cfg(all(test, unix))]
#[test]
fn rejects_authored_input_changed_after_the_final_sqlite_read() {
    use std::{fs, os::unix::fs::MetadataExt};
    let scratch = tempfile::tempdir().unwrap();
    let witness = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/mcp-server/test/transition-authorization-native-witness.ts");
    let seed = std::process::Command::new("bun")
        .arg(witness)
        .arg("--seed-step")
        .arg(scratch.path())
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "Bun fixture: {}",
        String::from_utf8_lossy(&seed.stderr),
    );
    let root = scratch
        .path()
        .join("bound v2 index")
        .canonicalize()
        .unwrap();
    assert!(observe(&root).is_some());
    for name in ["schema.sql", ".semctx/semantic/evidence.sem"] {
        let path = root.join(name);
        let before = fs::read(&path).unwrap();
        let initial_inode = fs::symlink_metadata(&path).unwrap().ino();
        let mut seen = false;
        let observed = observe_after_final_read(&root, || {
            seen = true;
            let mut changed = before.clone();
            changed.extend_from_slice(b"\n");
            fs::write(&path, changed).unwrap();
            assert_eq!(fs::symlink_metadata(&path).unwrap().ino(), initial_inode);
        });
        fs::write(&path, &before).unwrap();
        assert!(seen);
        assert!(observed.is_none(), "late change was admitted: {name}");
        assert!(observe(&root).is_some());
    }
    for name in [
        ".semctx/verification-state.json",
        ".semctx/semctx.db-wal",
        ".semctx/semctx.db-shm",
        ".semctx/semctx.db-journal",
    ] {
        let path = root.join(name);
        assert!(!path.exists());
        let mut created = false;
        let observed = observe_after_final_read(&root, || {
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
                .unwrap();
            created = true;
        });
        if created {
            fs::remove_file(path).unwrap();
        }
        assert!(created);
        assert!(observed.is_none(), "late file was admitted: {name}");
        assert!(observe(&root).is_some());
    }
}
