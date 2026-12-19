use super::{
    IndexGeneration, IndexRows, capture_generation_header, existing_index_path,
    generation_fingerprint, open_index_writer, require_checkpointed_schema,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use std::error::Error;
use std::io;
use std::path::Path;

pub struct ContextPackInputs {
    index: IndexGeneration,
    requested_task: Option<String>,
    selected_task: TaskFrameRow,
    task_frame: Value,
}

impl ContextPackInputs {
    pub fn task_frame(&self) -> &Value {
        &self.task_frame
    }

    pub fn matches_generation(&self, expected: &IndexGeneration) -> bool {
        self.index.path == expected.path && self.index.fingerprint == expected.fingerprint
    }

    pub fn raw_repository_rows(&self) -> io::Result<IndexRows> {
        self.index.raw_repository_rows()
    }
}

#[derive(PartialEq, Eq)]
struct TaskFrameRow {
    id: String,
    raw_task: String,
    payload: String,
    created_at: String,
}

fn task_frame_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskFrameRow> {
    Ok(TaskFrameRow {
        id: row.get(0)?,
        raw_task: row.get(1)?,
        payload: row.get(2)?,
        created_at: row.get(3)?,
    })
}

fn decode_task_frame(row: &TaskFrameRow) -> Result<Value, Box<dyn Error>> {
    let frame: Value = serde_json::from_str(&row.payload)?;
    let strings = |value: &Value| {
        value
            .as_array()
            .is_some_and(|members| members.iter().all(Value::is_string))
    };
    let hypotheses = frame["hypotheses"].as_array().is_some_and(|members| {
        members.iter().all(|hypothesis| {
            hypothesis["id"].is_string()
                && hypothesis["statement"].is_string()
                && hypothesis["confidence"]
                    .as_f64()
                    .is_some_and(|score| (0.0..=1.0).contains(&score))
                && strings(&hypothesis["evidenceIds"])
                && matches!(
                    hypothesis["status"].as_str(),
                    Some("unverified" | "supported" | "rejected")
                )
        })
    });
    if frame["id"] != row.id
        || frame["rawTask"] != row.raw_task
        || frame["createdAt"] != row.created_at
        || !matches!(
            frame["mode"].as_str(),
            Some(
                "bugfix"
                    | "feature"
                    | "refactor"
                    | "audit"
                    | "performance"
                    | "security"
                    | "migration"
            )
        )
        || ![
            "capabilities",
            "observedBehavior",
            "expectedBehavior",
            "boundedContexts",
            "hardInvariants",
            "softConstraints",
            "acceptanceEvidence",
            "nonGoals",
            "riskSurfaces",
        ]
        .iter()
        .all(|key| strings(&frame[*key]))
        || !hypotheses
    {
        return Err(format!("invalid persisted task frame {}", row.id).into());
    }
    Ok(frame)
}

fn select_context_frame(
    db: &Connection,
    task_id: Option<&str>,
) -> Result<Option<(TaskFrameRow, Value)>, Box<dyn Error>> {
    if let Some(task_id) = task_id {
        let selected = db
            .query_row(
                "SELECT id, raw_task, payload, created_at FROM task_frames WHERE id = ?1",
                [task_id],
                task_frame_row,
            )
            .optional()?;
        let Some(row) = selected else {
            return Ok(None);
        };
        let frame = decode_task_frame(&row)?;
        return Ok(Some((row, frame)));
    }
    let mut statement = db.prepare(
        "SELECT id, raw_task, payload, created_at FROM task_frames ORDER BY created_at DESC",
    )?;
    let mut selected = None;
    for row in statement.query_map([], task_frame_row)? {
        let row = row?;
        let frame = decode_task_frame(&row)?;
        if selected.is_none() {
            selected = Some((row, frame));
        }
    }
    Ok(selected)
}

pub fn read_checkpointed_task_frame(
    db: &Connection,
    task_id: &str,
) -> Result<Option<Value>, Box<dyn Error>> {
    Ok(select_context_frame(db, Some(task_id))?.map(|(_, frame)| frame))
}

pub fn capture_context_pack_inputs(
    destination: &Path,
    task_id: Option<&str>,
) -> Result<Option<ContextPackInputs>, Box<dyn Error>> {
    let path = existing_index_path(destination)?;
    let mut db = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    let tx = db.transaction()?;
    require_checkpointed_schema(&tx)?;
    let (metadata, fingerprint) = capture_generation_header(&tx)?;
    let Some((selected_task, task_frame)) = select_context_frame(&tx, task_id)? else {
        return Ok(None);
    };
    Ok(Some(ContextPackInputs {
        index: IndexGeneration {
            path,
            metadata,
            fingerprint,
        },
        requested_task: task_id.map(str::to_owned),
        selected_task,
        task_frame,
    }))
}

pub fn save_index_context_pack(
    destination: &Path,
    expected: &ContextPackInputs,
    pack: &Value,
) -> Result<(), Box<dyn Error>> {
    if pack["taskFrame"] != expected.task_frame {
        return Err(io::Error::other("context pack belongs to another task frame").into());
    }
    let task_id = expected.task_frame["id"]
        .as_str()
        .ok_or("task frame identity absent")?;
    let generated_at = pack["generatedAt"]
        .as_str()
        .ok_or("context pack timestamp absent")?;
    let payload = serde_json::to_string(pack)?;
    let path = existing_index_path(destination)?;
    if path != expected.index.path {
        return Err(io::Error::other("expected generation belongs to another index").into());
    }
    let mut db = open_index_writer(&path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_checkpointed_schema(&tx)?;
    if generation_fingerprint(&tx)? != expected.index.fingerprint {
        return Err(io::Error::other("index generation changed before saving context pack").into());
    }
    let current = select_context_frame(&tx, expected.requested_task.as_deref())?;
    if current.as_ref().map(|(row, _)| row) != Some(&expected.selected_task) {
        return Err(
            io::Error::other("selected task frame changed before saving context pack").into(),
        );
    }
    tx.execute(
        "INSERT OR REPLACE INTO context_packs (id, task_id, payload, generated_at) VALUES (?1, ?1, ?2, ?3)",
        params![task_id, payload, generated_at],
    )?;
    tx.commit()?;
    Ok(())
}
