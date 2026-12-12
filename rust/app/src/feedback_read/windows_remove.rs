use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use serde_json::json;
use windows_sys::Win32::Foundation::GENERIC_WRITE;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

use crate::report_output::{
    OutputError, OutputParent, discard_owned_stage_entry, is_incumbent_changed,
};

use super::{Outcome, StoreError, decode_records, serialize, timestamp};

const LOCKED: &str = "[STORE_ERROR] feedback writer lock exists: wait for the active writer; after an interrupted writer, inspect .semctx/feedback/records.json.lock and follow the documented manual recovery before retrying";
const LOCK_UNAVAILABLE: &str =
    "[STORE_ERROR] unable to acquire the feedback writer lock; check repository permissions";
const CONFLICT: &str =
    "[FEEDBACK_CONFLICT] feedback store changed since it was last read; re-read and retry";

enum Mutation<'a> {
    Remove(&'a str),
    #[cfg(feature = "windows-feedback-update-preview")]
    Update(&'a str, super::feedback_answer::Answer<'a>),
}

pub(super) fn run(root: &Path, id: &str) -> Option<Outcome> {
    mutate(root, Mutation::Remove(id), || Ok(()))
}

#[cfg(feature = "windows-feedback-update-preview")]
pub(super) fn run_update(
    root: &Path,
    id: &str,
    answer: super::feedback_answer::Answer<'_>,
) -> Option<Outcome> {
    mutate(root, Mutation::Update(id, answer), || Ok(()))
}

fn mutate(
    root: &Path,
    mutation: Mutation<'_>,
    before_replace: impl FnOnce() -> io::Result<()>,
) -> Option<Outcome> {
    if !root.is_absolute()
        || !crate::readiness::ordinary_path(root)
        || root
            .components()
            .collect::<std::path::PathBuf>()
            .as_os_str()
            != root.as_os_str()
    {
        return None;
    }
    let _root = OutputParent::open(root).ok()?;
    let workspace = root.join(".semctx");
    let feedback = workspace.join("feedback");
    let parent = match OutputParent::open(&feedback) {
        Ok(parent) => parent,
        Err(OutputError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Some(not_found());
        }
        Err(_) => return None,
    };
    let store = feedback.join("records.json");
    let incumbent = match parent.capture_incumbent(&store) {
        Ok(Some(incumbent)) => incumbent,
        Ok(None) => return Some(not_found()),
        Err(OutputError::Linked(path)) => return linked("feedback store file", &path),
        Err(_) => return None,
    };
    let mut records = match decode_records(incumbent.bytes(), &store) {
        Ok(records) => records,
        Err(StoreError::Corrupted(path)) => {
            let path = path.to_str()?;
            return Some(Outcome::failure(
                format!(
                    "[STORE_ERROR] feedback store is malformed at {path}; inspect or remove it manually before continuing"
                ),
                Some(json!({ "path": path })),
            ));
        }
        Err(_) => return None,
    };
    let id = match &mutation {
        Mutation::Remove(id) => *id,
        #[cfg(feature = "windows-feedback-update-preview")]
        Mutation::Update(id, _) => *id,
    };
    let Some(index) = records.iter().position(|record| record["recordId"] == id) else {
        return Some(not_found());
    };
    if serialize(&records).as_bytes() != incumbent.bytes() {
        return None;
    }
    let started_at = timestamp(time::OffsetDateTime::now_utc())?;
    let success = match mutation {
        Mutation::Remove(id) => {
            records.remove(index);
            json!({"removed": id})
        }
        #[cfg(feature = "windows-feedback-update-preview")]
        Mutation::Update(_, answer) => {
            let updated =
                super::feedback_answer::update_projection(&records[index], answer, &started_at)?;
            records[index] = super::record_projection(&updated)?;
            json!({"record": updated})
        }
    };
    let bytes = serialize(&records);
    #[cfg(feature = "windows-feedback-update-preview")]
    if bytes.len() as u64 > crate::report_output::INCUMBENT_LIMIT {
        return None;
    }
    let stage_parent = OutputParent::open(&workspace).ok()?;
    let lock_path = feedback.join("records.json.lock");
    let lock_payload = format!(
        "{}\n",
        json!({"schemaVersion":1,"pid":std::process::id(),"startedAt":started_at})
    );
    let mut lock = match acquire_lock(&parent, &lock_path) {
        Ok(lock) => lock,
        Err(outcome) => return Some(outcome),
    };
    let result = (|| {
        lock.write_all(lock_payload.as_bytes())?;
        let identity = parent.replace_identified_with_stage_cutoff(
            (&stage_parent, |_| Ok(())),
            &store,
            Some(&incumbent),
            bytes.as_bytes(),
            || before_replace().map_err(OutputError::from),
            |publish| publish(),
        )?;
        parent.require_published(&store, identity, bytes.as_bytes())?;
        Ok::<(), OutputError>(())
    })();
    let cleanup = discard_owned_stage_entry(&lock);
    drop(lock);
    if cleanup.is_err() {
        return Some(Outcome::failure(
            "[STORE_ERROR] feedback writer cleanup did not complete",
            None,
        ));
    }
    Some(match result {
        Ok(()) => Outcome::success(format!("{success:#}")),
        Err(error) if is_incumbent_changed(&error) => Outcome::failure(CONFLICT, None),
        Err(_) => Outcome::failure("[STORE_ERROR] unable to publish feedback safely", None),
    })
}

fn acquire_lock(parent: &OutputParent, path: &Path) -> Result<File, Outcome> {
    parent
        .revalidate()
        .map_err(|_| Outcome::failure(LOCK_UNAVAILABLE, None))?;
    check_lock_absent(path)?;
    match OpenOptions::new()
        .write(true)
        .access_mode(GENERIC_WRITE | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .create_new(true)
        .open(path)
    {
        Ok(file) => Ok(file),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(check_lock_absent(path)
            .err()
            .unwrap_or_else(|| Outcome::failure(LOCKED, None))),
        Err(_) => Err(Outcome::failure(LOCK_UNAVAILABLE, None)),
    }
}

fn check_lock_absent(path: &Path) -> Result<(), Outcome> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(metadata) if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
            Err(linked("feedback writer lock", path)
                .unwrap_or_else(|| Outcome::failure(LOCK_UNAVAILABLE, None)))
        }
        Ok(_) => Err(Outcome::failure(LOCKED, None)),
        Err(_) => Err(Outcome::failure(LOCK_UNAVAILABLE, None)),
    }
}

fn linked(label: &str, path: &Path) -> Option<Outcome> {
    Some(Outcome::failure(
        format!("[STORE_ERROR] {label} must not be a symlink"),
        Some(json!({ "path": path.to_str()? })),
    ))
}

fn not_found() -> Outcome {
    Outcome::failure("[INVALID_TASK_INPUT] feedback record was not found", None)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn windows_feedback_remove_preserves_replacement_before_publication() {
        preserves_replacement(|id| Mutation::Remove(id));
    }

    #[cfg(feature = "windows-feedback-update-preview")]
    #[test]
    fn windows_feedback_update_preserves_replacement_before_publication() {
        preserves_replacement(update_with_note);
    }

    fn preserves_replacement(operation: impl FnOnce(&str) -> Mutation<'_>) {
        let scratch = tempfile::tempdir().unwrap();
        let root = semctx_index_publication::canonical_repository_path(scratch.path()).unwrap();
        let workspace = root.join(".semctx");
        let feedback = workspace.join("feedback");
        fs::create_dir_all(&feedback).unwrap();
        let store = feedback.join("records.json");
        let lock = feedback.join("records.json.lock");
        let moved = root.join("original.json");
        let (id, record) = record("fictitious");
        let before = serialize(&[record]);
        fs::write(&store, &before).unwrap();

        let rival = &before;
        let result = mutate(&root, operation(&id), || {
            let raw = fs::read_to_string(&lock)?;
            let payload: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(payload["schemaVersion"], 1);
            assert_eq!(payload["pid"], std::process::id());
            let started_at = payload["startedAt"].as_str().unwrap();
            assert_eq!(started_at.len(), 24);
            assert!(started_at.ends_with('Z'));
            assert_eq!(raw, format!("{payload}\n"));
            assert!(fs::read_dir(&workspace)?.count() > 1);
            fs::rename(&store, &moved)?;
            fs::write(&store, rival)
        })
        .unwrap();

        assert_eq!(result.code, 1);
        assert!(result.stderr.unwrap().contains(CONFLICT));
        assert_eq!(fs::read_to_string(&store).unwrap(), *rival);
        assert_eq!(fs::read_to_string(&moved).unwrap(), before);
        assert!(!lock.exists());
        assert_eq!(fs::read_dir(workspace).unwrap().count(), 1);
    }
    #[cfg(feature = "windows-feedback-update-preview")]
    #[test]
    fn windows_feedback_update_refuses_growth_before_lock_and_publication() {
        let scratch = tempfile::tempdir().unwrap();
        let root = semctx_index_publication::canonical_repository_path(scratch.path()).unwrap();
        let feedback = root.join(".semctx/feedback");
        fs::create_dir_all(&feedback).unwrap();
        let store = feedback.join("records.json");
        let lock = feedback.join("records.json.lock");
        let cap = crate::report_output::INCUMBENT_LIMIT as usize;
        let (_, empty) = record("");
        let padding = cap - serialize(&[empty]).len();
        let (id, record) = record(&"a".repeat(padding));
        let before = serialize(&[record]);
        assert_eq!(before.len(), cap);
        fs::write(&store, &before).unwrap();

        for held_lock in [false, true] {
            if held_lock {
                fs::write(&lock, "existing writer").unwrap();
            }
            assert!(
                mutate(&root, update_with_note(&id), || {
                    panic!("oversized update entered publication")
                })
                .is_none()
            );
            assert_eq!(fs::read_to_string(&store).unwrap(), before);
            assert_eq!(fs::read_dir(root.join(".semctx")).unwrap().count(), 1);
            assert_eq!(
                fs::read_dir(&feedback).unwrap().count(),
                1 + usize::from(held_lock)
            );
            if held_lock {
                assert_eq!(fs::read_to_string(&lock).unwrap(), "existing writer");
            }
        }
    }

    #[cfg(feature = "windows-feedback-update-preview")]
    fn update_with_note(id: &str) -> Mutation<'_> {
        Mutation::Update(
            id,
            super::super::feedback_answer::Answer {
                outcome: "ignored",
                reason: Some("too-noisy"),
                note: Some("new note"),
            },
        )
    }

    fn record(head: &str) -> (String, serde_json::Value) {
        let identity = json!({
            "report": {"schemaVersion": 1, "contentDigest": format!("sha256:{}","a".repeat(64))},
            "finding": {"index": 1, "rule": "fixture", "digest": format!("sha256:{}","b".repeat(64))},
            "source": {"base": null, "head": head, "range": null}
        });
        let id = semctx_canonical::digest_canonical(&identity)
            .unwrap()
            .replacen("sha256:", "fb:", 1);
        let record = json!({
            "schemaVersion": 1, "recordId": id, "report": identity["report"],
            "finding": identity["finding"], "source": identity["source"], "outcome": "useful",
            "recordedAt": "2026-04-04T07:15:00.123Z", "updatedAt": "2026-04-04T07:15:00.123Z"
        });
        (id, record)
    }
}
