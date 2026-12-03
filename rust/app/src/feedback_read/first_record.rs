#[path = "first_model.rs"]
mod first_model;
#[path = "first_publication.rs"]
mod first_publication;

use super::{
    FILE, File, FileType, Mode, Outcome, Path, StoreAnchor, StoreError, fstat,
    open_nofollow_directory_chain, openat, read_anchored_store, same_snapshot,
};
use first_model::{Answer, Refusal, first_record};
use first_publication::{Failure, Published};
use semctx_cli_args::ParsedArgs;
use serde_json::json;
use std::io::Read;
use time::OffsetDateTime;

const MAX_REPORT_BYTES: u64 = 1024 * 1024;

pub(super) fn run(args: &ParsedArgs<'_>) -> Option<Outcome> {
    run_at(args, OffsetDateTime::now_utc())
}

fn run_at(args: &ParsedArgs<'_>, now: OffsetDateTime) -> Option<Outcome> {
    if !args.flag_bool("unix-feedback-record-preview")
        || !args.flag_bool("json")
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "unix-feedback-record-preview"
                    | "root"
                    | "report"
                    | "finding"
                    | "outcome"
                    | "reason"
                    | "note"
                    | "json"
            )
        })
    {
        return None;
    }
    let report_path = ordinary(args.flag_string("report")?)?;
    let root = ordinary(
        args.flag_string("root")
            .or_else(|| (!args.flags().iter().any(|(name, _)| *name == "root")).then_some("."))?,
    )?;
    let raw_index = args.flag_string("finding")?;
    let index = raw_index
        .parse::<u64>()
        .ok()
        .filter(|index| index.to_string() == raw_index)?;
    let directories = open_nofollow_directory_chain(report_path.parent()?).ok()?;
    let report = File::from(
        openat(
            directories.last()?,
            report_path.file_name()?,
            FILE,
            Mode::empty(),
        )
        .ok()?,
    );
    let status = fstat(&report).ok()?;
    if FileType::from_raw_mode(status.st_mode) != FileType::RegularFile || status.st_nlink != 1 {
        return None;
    }
    let mut bytes = Vec::new();
    (&report)
        .take(MAX_REPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_REPORT_BYTES || !same_snapshot(&status, &fstat(&report).ok()?) {
        return None;
    }
    let answer = Answer {
        outcome: args.flag_string("outcome")?,
        reason: args.flag_string("reason"),
        note: args.flag_string("note"),
    };
    let record = match first_record(std::str::from_utf8(&bytes).ok()?, index, answer, now) {
        Ok(record) => record,
        Err(Refusal::FindingNotFound { index, count }) => {
            return Some(Outcome::failure(
                format!("[INVALID_TASK_INPUT] report has no finding at index {index}"),
                Some(json!({"findingIndex": index, "findingCount": count})),
            ));
        }
        Err(_) => return None,
    };
    let root_anchors = open_nofollow_directory_chain(&root).ok()?;
    let anchor = match StoreAnchor::capture(&root, root_anchors.last()) {
        Ok(anchor) => anchor,
        Err(StoreError::Linked(label, path)) => {
            return Some(Outcome::failure(
                format!("[STORE_ERROR] {label} must not be a symlink"),
                Some(json!({"path": path.to_str()?})),
            ));
        }
        Err(_) => return None,
    };
    let (mut records, raw) = read_anchored_store(&anchor, &root, root_anchors.last()).ok()?;
    let incumbent = if anchor.entry.is_some() {
        if let Some(existing) = records
            .iter()
            .find(|existing| existing["recordId"] == record["recordId"])
        {
            if ["outcome", "reason", "note"]
                .into_iter()
                .all(|field| existing.get(field) == record.get(field))
            {
                return Some(Outcome::success(format!(
                    "{:#}",
                    json!({"status": "unchanged", "record": existing})
                )));
            }
            let existing_id = existing["recordId"].as_str()?;
            return Some(Outcome {
                stdout: None,
                stderr: Some(format!(
                    "{} feedback for finding {index} already has a different answer; use 'feedback update {existing_id}' to change it",
                    super::paint("ERROR", 31, super::color_enabled())
                )),
                code: 3,
            });
        }
        let canonical = format!("{:#}\n", json!({"schemaVersion": 1, "records": records}));
        if raw != canonical.as_bytes() || anchor.entry.as_ref()?.st_nlink != 1 {
            return None;
        }
        Some(raw)
    } else {
        if anchor.directories.len() != root_anchors.len() + 2 {
            return None;
        }
        None
    };
    let lock = format!(
        "{}\n",
        json!({"schemaVersion": 1, "pid": std::process::id(), "startedAt": record["recordedAt"]})
    );
    records.push(record.clone());
    let payload = format!("{:#}\n", json!({"schemaVersion": 1, "records": records}));
    if payload.len() as u64 > super::MAX_STORE_BYTES {
        return None;
    }
    let success = || format!("{:#}", json!({"status": "recorded", "record": record}));
    let directory = anchor.parent().ok()?;
    let destination = if incumbent.is_some() {
        first_publication::Destination::Replace
    } else {
        first_publication::Destination::Absent
    };
    let publish = first_publication::publish(
        directory,
        payload.as_bytes(),
        lock.as_bytes(),
        destination,
        || match &incumbent {
            Some(expected) => read_anchored_store(&anchor, &root, root_anchors.last())
                .is_ok_and(|(_, bytes)| bytes == *expected),
            None => anchor
                .require_current(&root, root_anchors.last(), None)
                .is_ok(),
        },
    );
    let outcome = match publish {
        Ok(Published::Clean) => Outcome::success(success()),
        Ok(Published::CleanupIncomplete(Failure::CleanupUnlink { name, error }))
            if matches!(error, rustix::io::Errno::ACCESS | rustix::io::Errno::PERM) =>
        {
            let path = root.join(".semctx/feedback").join(name);
            let reason = if error == rustix::io::Errno::ACCESS {
                "EACCES: permission denied"
            } else {
                "EPERM: operation not permitted"
            };
            Outcome::failure(
                format!("Error: {reason}, unlink '{}'", path.display()),
                None,
            )
        }
        Ok(Published::CleanupIncomplete(_)) => Outcome::failure(
            "[STORE_ERROR] feedback was published but writer cleanup did not complete",
            Some(json!({"recordId": record["recordId"]})),
        ),
        Err(Failure::Locked) => Outcome::failure(
            "[STORE_ERROR] feedback writer lock exists: wait for the active writer; after an interrupted writer, inspect .semctx/feedback/records.json.lock and follow the documented manual recovery before retrying",
            None,
        ),
        Err(Failure::LockLinked) => Outcome::failure(
            "[STORE_ERROR] feedback writer lock must not be a symlink",
            Some(
                json!({"path": root.join(".semctx/feedback/records.json.lock").display().to_string()}),
            ),
        ),
        Err(Failure::StoreLinked) => Outcome::failure(
            "[STORE_ERROR] feedback store file must not be a symlink",
            Some(json!({"path": root.join(".semctx/feedback/records.json").display().to_string()})),
        ),
        Err(Failure::Conflict) => Outcome::failure(
            "[FEEDBACK_CONFLICT] feedback store changed since it was last read; re-read and retry",
            None,
        ),
        Err(Failure::Io | Failure::Cleanup | Failure::CleanupUnlink { .. }) => {
            Outcome::failure("[STORE_ERROR] unable to publish feedback safely", None)
        }
    };
    Some(outcome)
}

fn ordinary(value: &str) -> Option<std::path::PathBuf> {
    if value.is_empty() || value.starts_with('-') {
        return None;
    }
    let raw = Path::new(value);
    if raw
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
        return None;
    }
    std::path::absolute(raw).ok()
}
