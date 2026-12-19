use std::error::Error;
use std::path::Path;

use semctx_index_snapshot::{decode_index_facts, read_checkpointed_index_health_snapshot};
use semctx_index_write::{SCHEMA_VERSION, capture_index_generation};
use semctx_sql_index::{
    PreparedIndex, analysis_input_hash, prepare_clean_markdown_relations, prepare_index,
};
use semctx_verification_state_native::capture_recordable_git_observation;
use semctx_verify_diff::{LegacyVerification, compute_legacy_diff, legacy_changed_files};
use serde_json::{Value, json};

#[cfg(all(unix, feature = "native-only"))]
use super::deprecated_repeat;
use super::graph_predicates::{
    deprecation_claims, first_annotation_graph, markdown_record_scope, markdown_repeat_scope,
    resolved_contradiction_graph, two_decision_record_scope,
};
#[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
use super::sql_v2_repeat;
#[cfg(all(unix, feature = "native-only"))]
use super::types::STATE_PATH;
use super::types::{Baseline, DATABASE_PATH};
#[cfg(all(unix, feature = "native-only"))]
use crate::index_v2_shared::missing;
use crate::index_v2_shared::{
    recording_input, require_sql_journals_absent, validate_sql_v2_generation, verify_worktree,
};

pub(crate) fn default_branch_base(root: &Path) -> Option<String> {
    let capture = semctx_git_observation::git_object_output(
        root,
        &["for-each-ref", "--format=%(symref)", "refs/remotes/**/HEAD"],
        1024 * 1024,
    );
    let fallback = || Some("<ref>".to_owned());
    let Ok(output) = capture else {
        return fallback();
    };
    if !output.status.success() {
        return fallback();
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    let branches: std::collections::BTreeSet<_> =
        text.lines().filter(|branch| !branch.is_empty()).collect();
    let mut branches = branches.into_iter();
    let Some(branch) = branches.next() else {
        return fallback();
    };
    if branches.next().is_some() || !branch.starts_with("refs/remotes/") {
        return fallback();
    }
    if !branch.is_ascii() {
        return None;
    }
    if !branch
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"._/+#-".contains(&byte))
    {
        return fallback();
    }
    let commit = format!("{branch}^{{commit}}");
    if !semctx_git_observation::git_object_output(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &commit,
        ],
        1024 * 1024,
    )
    .is_ok_and(|output| output.status.success())
    {
        return fallback();
    }
    Some(branch.to_owned())
}

#[cfg(all(feature = "native-only", unix))]
pub(crate) fn revalidate_excluded_python_edit(
    root: &Path,
    capture: fn(&Path) -> Result<Value, Box<dyn Error>>,
    before: &(Value, Vec<u8>),
    captured: &Value,
) -> std::io::Result<()> {
    if captured["legacyExcludedPythonEdit"] != true {
        return Ok(());
    }
    if &capture_recordable_git_observation(root)? != before
        || &capture(root).map_err(|error| std::io::Error::other(error.to_string()))? != captured
    {
        return Err(std::io::Error::other(
            "excluded Python edit changed before verification state publication",
        ));
    }
    Ok(())
}

#[cfg(all(unix, feature = "native-only"))]
pub(crate) fn revalidate_recorded_contradiction(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    database: &std::os::fd::OwnedFd,
    before: &(Value, Vec<u8>),
    sources: &Value,
    prepared: &PreparedIndex,
) -> std::io::Result<()> {
    let root = anchor.root_path();
    if &capture_recordable_git_observation(root)? != before
        || &semctx_sql_index::capture(root)
            .map_err(|error| std::io::Error::other(error.to_string()))?
            != sources
        || !missing(&root.join(STATE_PATH))
    {
        return Err(std::io::Error::other(
            "Markdown contradiction inputs changed before first verification state publication",
        ));
    }
    semctx_sql_index::revalidate_markdown_relation_inputs(root, sources, prepared)
        .and_then(|()| {
            deprecated_repeat::check_held_generation(anchor, database, prepared).map(|_| ())
        })
        .map_err(|error| std::io::Error::other(error.to_string()))
}

pub(crate) fn check_rebuilt_index(
    root: &Path,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let snapshot = read_checkpointed_index_health_snapshot(root)
        .map_err(|error| format!("cannot read rebuilt index: {error:?}"))?;
    let bindings = [
        (
            "control_index_snapshot_v1",
            &snapshot.control_index_snapshot,
        ),
        ("control_observed_hunks_v1", &snapshot.observed_hunk_index),
        (
            "plane_a_index_snapshot_v1",
            &snapshot.plane_a_index_snapshot,
        ),
        (
            "plane_a_unresolved_reference_index_v1",
            &snapshot.unresolved_reference_index,
        ),
    ];
    if snapshot.attestation_index.is_some()
        || snapshot.schema_version.as_deref() != Some(SCHEMA_VERSION)
        || bindings
            .iter()
            .any(|(key, value)| value.as_ref() != prepared.metadata.get(*key))
    {
        return Err("the analyzed index changed while recovery verification was running".into());
    }
    let rows = if deprecation_claims(&prepared.rows) || first_annotation_graph(&prepared.rows) {
        semctx_index_snapshot::decode_markdown_relation_facts(snapshot)?
    } else {
        decode_index_facts(snapshot)?
    };
    if semctx_index_publication::repository_facts_hash(&rows)?
        != prepared.seal["repositoryGraphHash"]
    {
        return Err("the analyzed index changed while recovery verification was running".into());
    }
    Ok(rows)
}

pub(crate) fn check_complete_sql_generation(
    root: &Path,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    require_sql_journals_absent(root)?;
    let generation = capture_index_generation(&root.join(DATABASE_PATH))?;
    let rows = validate_sql_v2_generation(
        generation.metadata(),
        generation.raw_repository_rows()?,
        prepared,
    )?;
    require_sql_journals_absent(root)?;
    Ok(rows)
}

pub(crate) fn block_provided_sql(underlying: &mut Value) -> Option<()> {
    if underlying["verdict"] != "PASS" || !underlying["findings"].as_array()?.is_empty() {
        return None;
    }
    underlying["head"] = json!("(provided)");
    underlying["verdict"] = json!("BLOCK");
    underlying["unknowns"].as_array_mut()?.push(json!(
        "No impact conclusion holds while the index binding is broken (SOURCE_IDENTITY_ABSENT). Re-run `semctx index`, then verify again."
    ));
    underlying["findings"] = json!([{
        "rule":"index_binding_stale", "tier":"strict", "severity":"block",
        "message":"impact was computed against an index bound to a different source state: SOURCE_IDENTITY_ABSENT",
        "nodeIds":[], "locations":[]
    }]);
    underlying["summary"]["blockCount"] = json!(1);
    Some(())
}

pub(crate) fn verify_provided_sql(
    diff: &[u8],
    capture: &Value,
    rows: &Value,
) -> Result<LegacyVerification, Box<dyn Error>> {
    let changed = legacy_changed_files(diff)?;
    let [path] = changed.as_slice() else {
        return Err("expected one supplied SQL path".into());
    };
    let files = capture["files"]
        .as_array()
        .ok_or("missing selected SQL source files")?;
    if !path.ends_with(".sql") || !files.iter().any(|file| file["relPath"] == *path) {
        return Err("supplied path is outside the selected SQL scope".into());
    }
    Ok(compute_legacy_diff(diff, rows, &capture["config"], &[])?)
}

pub(crate) fn verify_rebuilt_index(
    root: &Path,
    capture: impl Fn(&Path) -> Result<Value, Box<dyn Error>>,
    prepared: &PreparedIndex,
    before: &(Value, Vec<u8>),
    capture_before: &Value,
    baseline: &Baseline,
    publish: impl FnOnce(&str) -> std::io::Result<()>,
) -> Result<Value, Box<dyn Error>> {
    let recorded_at = prepared
        .metadata
        .get("indexed_at")
        .ok_or("missing index timestamp")?;
    let sql_v2 = capture_before["config"]["version"] == 2;
    let two_decisions =
        matches!(baseline, Baseline::Absent) && two_decision_record_scope(capture_before, prepared);
    let markdown = two_decisions || markdown_record_scope(capture_before, prepared);
    let repeat = cfg!(all(unix, feature = "native-only"))
        && !matches!(baseline, Baseline::Absent)
        && markdown_repeat_scope(capture_before, prepared);
    #[cfg(all(unix, feature = "native-only"))]
    let markdown_check = deprecated_repeat::check_complete_generation;
    #[cfg(not(all(unix, feature = "native-only")))]
    let markdown_check = check_rebuilt_index;
    let check = if sql_v2 || capture_before["legacyExcludedPythonEdit"] == true {
        check_complete_sql_generation
    } else if repeat
        || two_decisions
        || (cfg!(all(unix, feature = "native-only"))
            && resolved_contradiction_graph(&prepared.rows))
    {
        markdown_check
    } else {
        check_rebuilt_index
    };
    #[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
    let check = if sql_v2 && matches!(baseline, Baseline::Existing(_)) {
        sql_v2_repeat::check_generation
    } else {
        check
    };
    let rows = check(root, prepared)?;
    let analyzed = capture_recordable_git_observation(root)?;
    let current_capture = capture(root)?;
    if &analyzed != before
        || analyzed.0["headCommit"] != prepared.seal["indexedHeadCommit"]
        || analysis_input_hash(&current_capture)? != prepared.seal["indexedAnalysisInputHash"]
        || &current_capture != capture_before
        || !baseline.still_matches(root)
    {
        return Err("the rebuilt index inputs changed during recovery".into());
    }
    if markdown && (!analyzed.1.is_empty() || !repeat && !matches!(baseline, Baseline::Absent)) {
        return Err("unsupported Markdown recovery scope".into());
    }
    let prepare = if markdown {
        prepare_clean_markdown_relations
    } else {
        prepare_index
    };
    let current = prepare(
        root,
        &current_capture,
        recorded_at,
        prepared.seal["toolVersion"]
            .as_str()
            .ok_or("missing tool version")?,
    )?;
    if current.seal != prepared.seal || current.metadata != prepared.metadata {
        return Err("semantic or evidence inputs changed during recovery verification".into());
    }
    let report = if sql_v2 {
        semctx_verify_diff::compute_globs_v2_clean_diff(
            &analyzed.1,
            &rows,
            &current_capture["config"],
        )?
    } else {
        verify_worktree(root, &analyzed, &current_capture, &rows)?.report
    };
    let after = capture_recordable_git_observation(root)?;
    let capture_after = capture(root)?;
    let final_index = prepare(
        root,
        &capture_after,
        recorded_at,
        prepared.seal["toolVersion"]
            .as_str()
            .ok_or("missing tool version")?,
    )?;
    if &capture_after != capture_before
        || final_index.seal != prepared.seal
        || final_index.metadata != prepared.metadata
        || after != analyzed
        || !baseline.still_matches(root)
    {
        return Err("semantic or evidence inputs changed during recovery verification".into());
    }
    if markdown {
        semctx_sql_index::revalidate_markdown_relation_inputs(root, &capture_after, prepared)?;
    }
    check(root, prepared)?;
    publish(&recording_input(
        &before.0,
        &after.0,
        &analyzed.0,
        &report,
        recorded_at,
    ))?;
    Ok(report)
}
