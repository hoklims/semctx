use semctx_co_change::{GitCapture, historical_co_changes};
use semctx_index_write::SCHEMA_VERSION;
use semctx_sql_index::PreparedIndex;
use semctx_verify_diff::{LegacyVerification, compute_legacy_diff, legacy_changed_files};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::error::Error;
use std::io::{self, ErrorKind, IsTerminal};
use std::path::Path;

pub(crate) const REMEDY: &str = "semctx index --record";
pub(crate) const CLEAN_WORKING_DIFF: &str =
    "sha256:21dba70935f8f14f59199087ee440e16bec5dc567d8449b2cedf0c59c592abb1";
pub(crate) const STALE_BASELINE_UNKNOWN: &str = "Could not confirm index binding (UNSEALED: SEMANTIC_LIFECYCLE_INVALID); impact is reported without a freshness proof. Run semctx semantic check; for EVIDENCE_BASELINE_STALE, recover with semctx index --record.";

pub(crate) fn color_enabled() -> bool {
    io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

pub(crate) fn paint(text: &str, code: u8, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

pub(crate) fn tool_version() -> Option<String> {
    let package: Value =
        serde_json::from_str(include_str!("../../../packages/app-services/package.json")).ok()?;
    Some(format!(
        "{}@{}",
        package["name"].as_str()?,
        package["version"].as_str()?
    ))
}

pub(crate) fn canonical_recorded_time(stamp: &str) -> bool {
    let bytes = stamp.as_bytes();
    if bytes.len() != 24
        || !bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            10 => *byte == b'T',
            13 | 16 => *byte == b':',
            19 => *byte == b'.',
            23 => *byte == b'Z',
            _ => byte.is_ascii_digit(),
        })
    {
        return false;
    }
    let part = |start, end| {
        bytes[start..end]
            .iter()
            .fold(0_u8, |number, digit| number * 10 + (digit - b'0'))
    };
    let year = i32::from(part(0, 2)) * 100 + i32::from(part(2, 4));
    time::Month::try_from(part(5, 7))
        .is_ok_and(|month| time::Date::from_calendar_date(year, month, part(8, 10)).is_ok())
        && time::Time::from_hms(part(11, 13), part(14, 16), part(17, 19)).is_ok()
}

pub(crate) fn stale_baseline_status() -> Value {
    json!({
        "schemaVersion": 1, "kind": "control_freshness_status", "basis": "control_index_snapshot_v1",
        "verdict": "UNSEALED", "canRunHighRiskControl": false,
        "reasons": ["SEMANTIC_LIFECYCLE_INVALID"], "freshnessSeal": null,
        "explanation": [{
            "reason": "SEMANTIC_LIFECYCLE_INVALID", "code": "EVIDENCE_BASELINE_STALE",
            "detail": "The recorded verification baseline does not match the current analyzed content state. Run semctx index --record to rebuild, verify and record current evidence.",
            "remedy": REMEDY,
        }],
    })
}

pub(crate) fn missing(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

pub(crate) fn require_sql_journals_absent(root: &Path) -> std::io::Result<()> {
    ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"]
        .iter()
        .all(|name| missing(&root.join(".semctx").join(name)))
        .then_some(())
        .ok_or_else(|| std::io::Error::other("SQL journal sidecar is present"))
}

pub(crate) fn projected_generation_metadata(
    prepared: &PreparedIndex,
) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    let mut expected = prepared.metadata.clone();
    expected.insert("schema_version".into(), SCHEMA_VERSION.into());
    for (field, key) in [("nodes", "node_count"), ("edges", "edge_count")] {
        let count = prepared.rows["graph"][field]
            .as_array()
            .ok_or("prepared index graph is missing rows")?
            .len();
        expected.insert(key.into(), count.to_string());
    }
    Ok(expected)
}

pub(crate) fn validate_sql_v2_generation(
    metadata: &BTreeMap<String, String>,
    raw: semctx_index_write::IndexRows,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let expected = projected_generation_metadata(prepared)?;
    if expected.len() != 10 || metadata != &expected {
        return Err(
            "the analyzed SQL index metadata changed before verification state publication".into(),
        );
    }
    let rows = semctx_index_snapshot::decode_sql_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )?;
    if semctx_index_publication::repository_facts_hash(&rows)?
        != prepared.seal["repositoryGraphHash"]
    {
        return Err(
            "the analyzed SQL index facts changed before verification state publication".into(),
        );
    }
    Ok(rows)
}

pub(crate) fn validate_change_scope(
    diff: &[u8],
    capture: &Value,
) -> Result<Vec<String>, Box<dyn Error>> {
    let changed = legacy_changed_files(diff)?;
    let tracked_patch: Vec<u8> = serde_json::from_value(capture["trackedPatch"].clone())?;
    let files = capture["files"]
        .as_array()
        .ok_or("missing selected SQL source files")?;
    if changed != legacy_changed_files(&tracked_patch)? {
        return Err("Git verification and indexed SQL change scopes disagree".into());
    }
    if capture["legacyExcludedPythonEdit"] == true {
        let [path] = changed.as_slice() else {
            return Err("expected exactly one excluded Python edit".into());
        };
        let observed = capture["candidates"].as_array().is_some_and(|candidates| {
            candidates.iter().any(|candidate| {
                candidate["relPath"] == path.as_str()
                    && candidate["language"] == "python"
                    && candidate["selectionDecision"] == "excluded"
                    && candidate["reason"] == "LEGACY_UNSUPPORTED_EXTENSION"
            })
        });
        if !observed {
            return Err("edited Python path must be excluded from v1 analysis".into());
        }
        return Ok(changed);
    }
    if changed
        .iter()
        .any(|path| !files.iter().any(|file| file["relPath"] == *path))
    {
        return Err("Git verification and indexed SQL change scopes disagree".into());
    }
    Ok(changed)
}

pub(crate) fn verify_worktree(
    root: &Path,
    observation: &(Value, Vec<u8>),
    captured: &Value,
    rows: &Value,
) -> Result<LegacyVerification, Box<dyn Error>> {
    let changed = validate_change_scope(&observation.1, captured)?;
    let head = observation.0["headCommit"]
        .as_str()
        .ok_or("missing verified HEAD")?;
    let changes = worktree_co_changes(root, &changed, head)?;
    Ok(compute_legacy_diff(
        &observation.1,
        rows,
        &captured["config"],
        &changes,
    )?)
}

pub(crate) fn worktree_co_changes(
    root: &Path,
    changed: &[String],
    head: &str,
) -> Result<Vec<semctx_co_change::CoChange>, Box<dyn Error>> {
    historical_co_changes(changed, head, || -> std::io::Result<GitCapture> {
        let output = semctx_git_observation::git_object_output(
            root,
            &[
                "log",
                "--no-merges",
                "--name-status",
                "--find-renames",
                "--format=%x1e",
                "-n",
                "400",
                head,
                "--",
            ],
            256 * 1024 * 1024,
        )?;
        Ok(GitCapture {
            success: output.status.success(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    })
    .map_err(|error| format!("cannot observe co-change history: {error:?}").into())
}

pub(crate) fn strict_co_changes(
    root: &Path,
    files: &[String],
    head: &str,
) -> Option<Vec<semctx_co_change::CoChange>> {
    historical_co_changes(files, head, || -> std::io::Result<GitCapture> {
        let output = semctx_git_observation::git_object_output(
            root,
            &[
                "-c",
                "core.fsmonitor=false",
                "log",
                "--no-merges",
                "--name-status",
                "--find-renames",
                "--format=%x1e",
                "-n",
                "400",
                head,
                "--",
            ],
            256 * 1024 * 1024,
        )?;
        Ok(GitCapture {
            success: output.status.success() && output.stderr.is_empty(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    })
    .ok()
}

pub(crate) fn recording_input(
    before: &Value,
    after: &Value,
    analyzed: &Value,
    report: &Value,
    recorded_at: &str,
) -> String {
    json!({
        "before": before, "after": after, "analyzedSourceHash": analyzed["analyzedSourceHash"],
        "verdict": report["verdict"], "recordedAt": recorded_at,
    })
    .to_string()
}
