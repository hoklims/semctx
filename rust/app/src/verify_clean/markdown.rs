use super::{Binding, VerificationInputs, index_read, index_record};
use semctx_verification_state_native::capture_recordable_git_observation;
use serde_json::Value;
use std::path::Path;

pub(super) fn observe(root: &Path) -> Option<VerificationInputs> {
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if crate::index_repository::is_v2_config(root) {
        return None;
    }
    if semctx_sql_index::legacy_sql_excluded_by_typescript(root) {
        return None;
    }
    let baseline = index_read::optional_baseline(root).ok()?;
    let git = capture_recordable_git_observation(root).ok()?;
    let clean = git.1.is_empty();
    let capture = if clean {
        semctx_sql_index::capture(root)
    } else {
        semctx_sql_index::capture_markdown_relations_for_verify(root)
    }
    .ok()?;
    let changed = index_record::validate_change_scope(&git.1, &capture).ok()?;
    if (!clean && changed.is_empty())
        || changed
            .iter()
            .any(|path| !path.ends_with(".md") && !path.ends_with(".mdx"))
    {
        return None;
    }
    let snapshot = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root).ok()?;
    let capture_record: Value =
        serde_json::from_str(snapshot.control_index_snapshot.as_deref()?).ok()?;
    let time = capture_record["capturedAt"]
        .as_str()
        .filter(|time| index_read::canonical_recorded_time(time))?;
    let version = index_read::tool_version()?;
    let expected = if clean {
        semctx_sql_index::prepare_clean_markdown_relations(root, &capture, time, &version)
    } else {
        semctx_sql_index::reconstruct_markdown_relations_for_verify(root, &capture, time, &version)
    }
    .ok()?;
    let metadata = [
        (
            "control_index_snapshot_v1",
            snapshot.control_index_snapshot.as_deref(),
        ),
        (
            "control_observed_hunks_v1",
            snapshot.observed_hunk_index.as_deref(),
        ),
        (
            "plane_a_index_snapshot_v1",
            snapshot.plane_a_index_snapshot.as_deref(),
        ),
        (
            "plane_a_unresolved_reference_index_v1",
            snapshot.unresolved_reference_index.as_deref(),
        ),
    ];
    if git.0["headCommit"] != expected.seal["indexedHeadCommit"]
        || snapshot.schema_version.as_deref() != Some(semctx_index_write::SCHEMA_VERSION)
        || metadata
            .iter()
            .any(|(key, value)| expected.metadata.get(*key).map(String::as_str) != *value)
    {
        return None;
    }
    if snapshot.attestation_index.is_some() {
        return None;
    }
    let registry: Value =
        serde_json::from_str(snapshot.unresolved_reference_index.as_deref()?).ok()?;
    let named = registry["references"]
        .as_array()?
        .iter()
        .map(|reference| {
            Some(format!(
                "{} -({})-> {}",
                reference["from"].as_str()?,
                reference["kind"].as_str()?,
                reference["missing"].as_str()?,
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    let unresolved = (!named.is_empty()).then(|| {
        format!(
            "Authored references name targets this repository does not contain: {}.",
            named.join("; ")
        )
    });
    let rows = semctx_index_snapshot::decode_markdown_relation_facts(snapshot).ok()?;
    if semctx_index_publication::repository_facts_hash(&rows).ok()?
        != expected.seal["indexedRepositoryGraphHash"]
    {
        return None;
    }
    semctx_sql_index::revalidate_markdown_relation_inputs(root, &capture, &expected).ok()?;
    if let Some(baseline) = &baseline {
        index_record::validate_markdown_record_baseline(root, &git, &capture, &expected, baseline)
            .ok()?;
    }
    if index_read::optional_baseline(root).ok()? != baseline {
        return None;
    }
    Some(VerificationInputs {
        git,
        capture,
        rows,
        binding: Binding::MarkdownReadOnly {
            seal: expected.seal,
            unresolved,
            baseline,
        },
    })
}
