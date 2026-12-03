use std::path::Path;

use semctx_verification_state_native::reconstruct_clean_parent_git_state;
use serde_json::{Value, json};

use super::{Binding, VerificationInputs, capture_recordable_git_observation};
use crate::{index_read, index_record};

pub(super) fn observe(
    root: &Path,
    baseline: &index_record::Baseline,
) -> Option<VerificationInputs> {
    let index_record::Baseline::Existing(prior) = baseline else {
        return None;
    };
    let state: Value = serde_json::from_slice(prior.bytes()).ok()?;
    if state["version"] != 3 || state["verdict"] != "PASS" {
        return None;
    }
    let old = state["headCommit"].as_str()?;
    let git = capture_recordable_git_observation(root).ok()?;
    let head = git.0["headCommit"].as_str()?;
    if old == head || git.1.is_empty() {
        return None;
    }
    let historical = reconstruct_clean_parent_git_state(root, head, old).ok()?;
    if historical
        .as_object()?
        .iter()
        .any(|(key, value)| state[key] != *value)
        || ["headTreeHash", "indexStateHash"]
            .into_iter()
            .any(|key| historical[key] != git.0[key])
    {
        return None;
    }
    let recorded_at = state["recordedAt"].as_str()?;
    if !index_read::canonical_recorded_time(recorded_at) {
        return None;
    }
    let prior_input = json!({
        "before": historical, "after": historical,
        "analyzedSourceHash": historical["analyzedSourceHash"],
        "verdict": "PASS", "recordedAt": recorded_at,
    });
    let canonical =
        semctx_verification_state_native::verification_state_bytes(&prior_input.to_string())
            .ok()?;
    if prior.bytes() != canonical {
        return None;
    }
    let capture = semctx_sql_index::capture(root).ok()?;
    let changed = index_record::validate_change_scope(&git.1, &capture).ok()?;
    let [path] = changed.as_slice() else {
        return None;
    };
    let snapshot = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root).ok()?;
    let indexed: semctx_index_publication::IndexedInputs =
        serde_json::from_str(snapshot.control_index_snapshot.as_deref()?).ok()?;
    let version = index_read::tool_version()?;
    if indexed.inputs.head_commit != old
        || !index_read::canonical_recorded_time(&indexed.captured_at)
        || indexed.inputs.tool_version != version
    {
        return None;
    }
    let raw_indexed_at = || {
        semctx_index_snapshot::read_checkpointed_index_summary(root)
            .ok()
            .map(|(_, _, indexed_at)| indexed_at)
    };
    if raw_indexed_at()?.as_str() != indexed.captured_at {
        return None;
    }
    let old_capture = prior_capture(root, old, path, &capture)?;
    let expected =
        semctx_sql_index::prepare_index(root, &old_capture, &indexed.captured_at, &version).ok()?;
    let rows = index_record::check_rebuilt_index(root, &expected).ok()?;
    if raw_indexed_at()?.as_str() != indexed.captured_at {
        return None;
    }
    let binding = expected.seal["sealHash"].as_str()?.to_owned();
    Some(VerificationInputs {
        git,
        capture,
        rows,
        binding: Binding::ParentMismatch(binding),
    })
}

fn prior_capture(root: &Path, old: &str, path: &str, captured: &Value) -> Option<Value> {
    let entry = semctx_git_observation::git_object_output(
        root,
        &["ls-tree", "-z", "--full-tree", old, "--", path],
        8192,
    )
    .ok()?;
    if !entry.status.success() || !entry.stderr.is_empty() {
        return None;
    }
    let (header, listed) = std::str::from_utf8(&entry.stdout)
        .ok()?
        .strip_suffix('\0')?
        .split_once('\t')?;
    if listed != path {
        return None;
    }
    let mut fields = header.split(' ');
    let (Some("100644" | "100755"), Some("blob"), Some(oid), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return None;
    };
    if oid.len() != old.len()
        || !oid
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let bytes = semctx_git_observation::read_local_git_blob(root, oid, 1024 * 1024).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let mut capture = captured.clone();
    if capture["files"].as_array()?.iter().any(|file| {
        file["relPath"]
            .as_str()
            .is_none_or(|file| !file.ends_with(".sql"))
    }) {
        return None;
    }
    let file = capture["files"]
        .as_array_mut()?
        .iter_mut()
        .find(|file| file["relPath"] == path)?;
    file["content"] = json!(text);
    capture["gitStatus"] =
        json!(format!("# branch.oid {old}\0# branch.head (detached)\0").as_bytes());
    capture["trackedPatch"] = json!([]);
    Some(capture)
}

pub(super) fn block(report: &mut Value) -> Option<()> {
    const REASON: &str = "ANALYZED_COMMIT_MISMATCH";
    report["verdict"] = json!("BLOCK");
    let unknown = json!(format!(
        "No impact conclusion holds while the index binding is broken ({REASON}). Re-run `semctx index`, then verify again."
    ));
    let unknowns = report["unknowns"].as_array_mut()?;
    if !unknowns.contains(&unknown) {
        unknowns.push(unknown);
    }
    report["findings"].as_array_mut()?.push(json!({
        "rule": "index_binding_stale",
        "tier": "strict",
        "severity": "block",
        "message": format!("impact was computed against an index bound to a different source state: {REASON}"),
        "nodeIds": [], "locations": []
    }));
    report["summary"]["blockCount"] =
        json!(report["summary"]["blockCount"].as_u64()?.checked_add(1)?);
    Some(())
}
