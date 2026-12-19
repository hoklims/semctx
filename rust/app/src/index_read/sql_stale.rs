use std::path::Path;

use semctx_canonical::digest_canonical;
use semctx_index_publication::{IndexedInputs, observe_empty_model};
use semctx_index_snapshot::decode_index_facts;
use serde_json::{Value, json};

#[cfg(feature = "native-only")]
use super::baseline::lowercase_hex;
#[cfg(unix)]
use super::baseline::prepare_observed_sql;
use super::baseline::{
    Failure, assess_checkpointed_index, check_baseline, optional_baseline, parse_meta, read_index,
    read_plane_binding, status_report, valid_baseline, valid_digest,
};
#[cfg(feature = "native-only")]
use super::health::index_health;
#[cfg(all(feature = "native-only", any(unix, windows)))]
use crate::index_v2_shared::CLEAN_WORKING_DIFF;
use crate::index_v2_shared::{stale_baseline_status, tool_version};

#[cfg(feature = "native-only")]
pub(crate) fn setup_sql_health(
    root: &Path,
    prepared: &semctx_sql_index::PreparedIndex,
    git_evidence: &Value,
    baseline: &crate::index_record::types::Baseline,
) -> Result<Value, Failure> {
    let (snapshot, indexed) = read_index(root)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, prepared, git_evidence)?;
    if seal != prepared.seal || !baseline.still_matches(root) {
        return Err(
            "published setup index or baseline differs from the verified generation".into(),
        );
    }
    let status = if baseline.is_stale(git_evidence) {
        stale_baseline_status()
    } else {
        status_report(seal)?
    };
    index_health(&status, &plane)
}

#[derive(PartialEq)]
pub(crate) struct StaleSqlIndex {
    pub rows: Value,
    pub binding: String,
}

pub(crate) fn read_stale_sql_index(
    root: &Path,
    git: &Value,
    capture: &Value,
    version: &str,
) -> Result<StaleSqlIndex, Failure> {
    let (snapshot, indexed) = read_index(root)?;
    let baseline = optional_baseline(root)?.ok_or("missing stale verification baseline")?;
    let state = valid_baseline(&baseline)?;
    if state["contentStateHash"] == git["contentStateHash"]
        || state["repositoryStateHash"] == git["repositoryStateHash"]
        || ["headCommit", "headTreeHash", "indexStateHash"]
            .into_iter()
            .any(|key| state[key] != git[key])
    {
        return Err("outside stale tracked-edit scope".into());
    }
    let expected = semctx_sql_index::prepare_index(root, capture, &indexed.captured_at, version)?;
    let plane = read_plane_binding(&snapshot, &indexed)?;
    let working_diff = indexed
        .inputs
        .working_diff_hash
        .as_deref()
        .ok_or("missing stored working diff digest")?;
    let observed = parse_meta(snapshot.observed_hunk_index.as_deref())?;
    let sidecar = &plane["sidecar"];
    if snapshot.schema_version.as_deref() != Some(semctx_index_write::SCHEMA_VERSION)
        || indexed.inputs.store_schema_version.to_string() != semctx_index_write::SCHEMA_VERSION
        || indexed.inputs.head_commit.as_deref() != git["headCommit"].as_str()
        || indexed.inputs.repository_root != expected.seal["repositoryRoot"]
        || indexed.inputs.tool_version != version
        || indexed.inputs.semantic_model_hash != expected.seal["semanticModelHash"]
        || sidecar["producerConfigurationDigest"] != digest_canonical(&capture["config"])?
        || plane["repositoryGraphHash"] != indexed.inputs.repository_graph_hash
        || !read_stale_hunks(
            &observed,
            &indexed,
            working_diff,
            capture["repositoryIdentity"]
                .as_str()
                .ok_or("missing repository identity")?,
        )?
    {
        return Err("unsupported stale verification index binding".into());
    }
    let binding = digest_canonical(
        &json!({"control": snapshot.control_index_snapshot, "baseline": baseline}),
    )?;
    let rows = decode_index_facts(snapshot)?;
    if semctx_index_publication::repository_facts_hash(&rows)?
        != indexed.inputs.repository_graph_hash
    {
        return Err("stale verification store facts differ from their binding".into());
    }
    Ok(StaleSqlIndex { rows, binding })
}

fn read_stale_hunks(
    observed: &Value,
    indexed: &IndexedInputs,
    working_diff: &str,
    identity: &str,
) -> Result<bool, Failure> {
    let payload = json!({
        "schemaVersion": 1,
        "repositoryIdentity": identity,
        "workingDiffHash": working_diff,
        "hunks": observed["hunks"],
    });
    let mut expected = payload.clone();
    expected["indexHash"] = json!(digest_canonical(&payload)?);
    let hunks = observed["hunks"]
        .as_array()
        .ok_or("invalid stored observed hunks")?;
    Ok(observed == &expected
        && valid_digest(&observed["workingDiffHash"])
        && observed["indexHash"] == indexed.observed_hunk_index_hash
        && !hunks.iter().any(|hunk| {
            hunk["schemaVersion"] != 1
                || hunk["repositoryIdentity"] != identity
                || !valid_digest(&hunk["identity"])
                || hunk["rawHunkBytes"]["encoding"] != "base64"
                || !hunk["rawHunkBytes"]["value"].is_string()
        }))
}

pub(crate) fn observe_stale_status(root: &Path, version: &str) -> Result<Value, Failure> {
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if crate::index_repository::is_v2_config(root) {
        return Err("legacy SQL stale fast-path requires config version 1".into());
    }
    if semctx_sql_index::legacy_sql_excluded_by_typescript(root) {
        return Err("legacy SQL fast-path excluded by TypeScript sources".into());
    }
    let git = semctx_verification_state_native::capture_recordable_git_observation(root)?;
    let capture = semctx_sql_index::capture(root)?;
    let stale = read_stale_sql_index(root, &git.0, &capture, version)?;
    if semctx_verification_state_native::capture_recordable_git_observation(root)? != git
        || semctx_sql_index::capture(root)? != capture
        || read_stale_sql_index(root, &git.0, &capture, version)? != stale
    {
        return Err("stale verification inputs changed during freshness capture".into());
    }
    Ok(stale_baseline_status())
}

#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) fn doctor_staged_sql_health(root: &Path, mut config: Value) -> Option<Value> {
    use semctx_index_publication::{canonical_repository_path, repository_facts_hash};
    use semctx_index_snapshot::decode_sql_facts;
    use semctx_verification_state_native::capture_staged_git_state;

    let git = capture_staged_git_state(root).ok()?;
    let baseline = optional_baseline(root).ok()??;
    let state = valid_baseline(&baseline).ok()?;
    if git["repositoryStateHash"] != git["indexStateHash"]
        || git["indexStateHash"] == git["headTreeHash"]
        || state["headCommit"] != git["headCommit"]
        || state["headTreeHash"] != git["headTreeHash"]
        || state["indexStateHash"] != git["headTreeHash"]
        || state["repositoryStateHash"] != git["headTreeHash"]
        || state["contentStateHash"] == git["contentStateHash"]
    {
        return None;
    }
    let root = canonical_repository_path(root).ok()?;
    config["repositoryRoot"] = json!(root.to_str()?);
    let version = tool_version()?;
    let (snapshot, indexed) = read_index(&root).ok()?;
    let plane = read_plane_binding(&snapshot, &indexed).ok()?;
    let ledger = plane["sidecar"]["discoveryLedger"].as_array()?;
    if config["version"] != 1
        || indexed.inputs.head_commit.as_deref() != Some(git["headCommit"].as_str()?)
        || indexed.inputs.repository_root != root.to_str()?.replace('\\', "/")
        || indexed.inputs.tool_version != version
        || indexed.inputs.semantic_model_hash != observe_empty_model(&root).ok()?
        || indexed.inputs.working_diff_hash.as_deref() != Some(CLEAN_WORKING_DIFF)
        || plane["sidecar"]["producerConfigurationDigest"] != digest_canonical(&config).ok()?
        || plane["repositoryGraphHash"] != indexed.inputs.repository_graph_hash
        || snapshot.schema_version.as_deref() != Some(semctx_index_write::SCHEMA_VERSION)
    {
        return None;
    }
    let changes = semctx_git_observation::git_output(
        &root,
        &[
            "diff",
            "--cached",
            "--name-status",
            "-z",
            "--no-renames",
            "HEAD",
            "--",
            ".",
        ],
        256 * 1024 * 1024,
    )
    .ok()?;
    if !changes.status.success() || !changes.stderr.is_empty() {
        return None;
    }
    let text = std::str::from_utf8(&changes.stdout)
        .ok()?
        .strip_suffix('\0')?;
    let fields = text.split('\0').collect::<Vec<_>>();
    let records = fields.chunks_exact(2);
    if !records.remainder().is_empty()
        || !records.into_iter().all(|change| {
            change[0] == "M"
                && ledger.iter().any(|entry| {
                    entry["selectionDecision"] == "selected"
                        && entry["scope"]["language"] == "sql"
                        && entry["scope"]["selectedPaths"] == json!([change[1]])
                })
        })
    {
        return None;
    }
    let facts = decode_sql_facts(snapshot).ok()?;
    if repository_facts_hash(&facts).ok()? != indexed.inputs.repository_graph_hash
        || capture_staged_git_state(&root).ok()? != git
        || optional_baseline(&root).ok()?? != baseline
    {
        return None;
    }
    index_health(&stale_baseline_status(), &plane).ok()
}

#[cfg(feature = "native-only")]
pub(crate) fn assess_setup_sql(root: &Path, version: &str) -> Result<(Value, Value), Failure> {
    #[cfg(any(unix, windows))]
    if crate::index_repository::is_v2_config(root) {
        return Err("legacy SQL setup fast-path requires config version 1".into());
    }
    if semctx_sql_index::legacy_sql_excluded_by_typescript(root) {
        return Err("legacy SQL setup fast-path excluded by TypeScript sources".into());
    }
    if optional_baseline(root)?.is_some() {
        return Err("setup read requires no verification baseline".into());
    }
    let (snapshot, indexed) = read_index(root)?;
    let evidence = observe_setup_read_head(root)?;
    let capture = semctx_sql_index::capture_for_setup(root, None)?;
    let prepared =
        semctx_sql_index::prepare_setup_index(root, &capture, &indexed.captured_at, version)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, &prepared, &evidence)?;
    if seal != prepared.seal
        || observe_setup_read_head(root)? != evidence
        || semctx_sql_index::capture_for_setup(root, None)? != capture
        || optional_baseline(root)?.is_some()
    {
        return Err("setup index or source observations differ from publication".into());
    }
    let (snapshot, indexed) = read_index(root)?;
    let (observed_seal, observed_plane) =
        assess_checkpointed_index(snapshot, indexed, &prepared, &evidence)?;
    if observed_seal != seal || observed_plane != plane {
        return Err("setup index changed during capture".into());
    }
    Ok((status_report(seal)?, plane))
}

#[cfg(feature = "native-only")]
fn observe_setup_read_head(root: &Path) -> Result<Value, Failure> {
    let git = |args: &[&str]| -> Result<String, Failure> {
        let command = ["-c", "core.fsmonitor=false"]
            .into_iter()
            .chain(args.iter().copied())
            .collect::<Vec<_>>();
        let output = semctx_git_observation::git_output(root, &command, 1024 * 1024)?;
        if !output.status.success() || !output.stderr.is_empty() {
            return Err("setup Git observation refused".into());
        }
        Ok(String::from_utf8(output.stdout)?)
    };
    let tracked = git(&["ls-files", "--cached", "-v", "-z"])?;
    let paths = tracked
        .strip_suffix('\0')
        .ok_or("incomplete setup tracked inventory")?
        .split('\0')
        .map(|record| {
            record
                .strip_prefix("H ")
                .filter(|path| !path.is_empty())
                .ok_or("unsupported setup tracked path")
        })
        .collect::<Result<Vec<_>, _>>()?;
    for paths in paths.chunks(65_536) {
        let mut request = Vec::new();
        let mut expected = std::collections::BTreeSet::new();
        for path in paths {
            expected.insert(*path);
            request.extend_from_slice(path.as_bytes());
            request.push(0);
        }
        let attributes = if paths.len() <= 32 && request.len() <= 4096 {
            let mut args = vec!["check-attr", "--all", "-z", "--"];
            args.extend_from_slice(paths);
            git(&args)?
        } else {
            let output = semctx_git_observation::git_object_output_with_stdin(
                root,
                &[
                    "-c",
                    "core.fsmonitor=false",
                    "check-attr",
                    "--all",
                    "-z",
                    "--stdin",
                ],
                request,
                semctx_git_observation::DEFAULT_GIT_TIMEOUT,
                256 * 1024 * 1024,
            )?;
            if !output.status.success() || !output.stderr.is_empty() {
                return Err("setup Git observation refused".into());
            }
            String::from_utf8(output.stdout)?
        };
        if attributes.is_empty() {
            continue;
        }
        let fields = attributes
            .strip_suffix('\0')
            .ok_or("incomplete setup attribute evidence")?
            .split('\0')
            .collect::<Vec<_>>();
        let mut chunks = fields.chunks_exact(3);
        if !chunks.remainder().is_empty()
            || chunks.any(|entry| {
                !expected.contains(entry[0])
                    || entry[1].is_empty()
                    || entry[2].is_empty()
                    || matches!(entry[1], "filter" | "ident" | "working-tree-encoding")
            })
        {
            return Err("unsupported setup Git attributes".into());
        }
    }
    let head = git(&["rev-parse", "--verify", "HEAD"])?;
    let head = head.trim_end_matches(['\r', '\n']);
    if !matches!(head.len(), 40 | 64) || !lowercase_hex(head) {
        return Err("invalid setup Git HEAD".into());
    }
    Ok(json!({"headCommit": head}))
}

pub(crate) struct SqlAssessment {
    pub(crate) status: Value,
    pub(crate) plane: Value,
    pub(crate) prepared: semctx_sql_index::PreparedIndex,
}

pub(crate) fn sealed_dirty_sql_graph_inputs(root: &Path, status: &Value) -> Option<(Value, Value)> {
    let observed = assess_sql(root, &tool_version()?).ok()?;
    if &observed.status != status
        || observed.status["verdict"] != "DIRTY_KNOWN"
        || observe_empty_model(root).ok()? != status["freshnessSeal"]["semanticModelHash"]
        || semctx_index_publication::repository_facts_hash(&observed.prepared.rows).ok()?
            != status["freshnessSeal"]["repositoryGraphHash"]
    {
        return None;
    }
    let hunk_index = parse_meta(
        observed
            .prepared
            .metadata
            .get("control_observed_hunks_v1")
            .map(String::as_str),
    )
    .ok()?;
    Some((observed.prepared.rows, hunk_index))
}

pub(crate) fn assess_sql(root: &Path, tool_version: &str) -> Result<SqlAssessment, Failure> {
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if crate::index_repository::is_v2_config(root) {
        return Err("legacy SQL fast-path requires config version 1".into());
    }
    if semctx_sql_index::legacy_sql_excluded_by_typescript(root) {
        return Err("legacy SQL fast-path excluded by TypeScript sources".into());
    }
    let verified = semctx_verification_state_native::capture_recordable_git_observation(root)?;
    let observed = semctx_sql_index::capture(root)?;
    let baseline = optional_baseline(root)?;
    check_baseline(baseline.as_deref(), &verified.0)?;
    let (snapshot, indexed) = read_index(root)?;
    #[cfg(unix)]
    let target_model = semctx_index_publication::TargetSemanticRead::observe(root).ok();
    #[cfg(unix)]
    let expected = prepare_observed_sql(
        root,
        &observed,
        &indexed,
        tool_version,
        target_model.as_ref(),
    )?;
    #[cfg(not(unix))]
    let expected =
        semctx_sql_index::prepare_index(root, &observed, &indexed.captured_at, tool_version)?;
    let (seal, plane) = assess_checkpointed_index(snapshot, indexed, &expected, &verified.0)?;
    if semctx_verification_state_native::capture_recordable_git_observation(root)? != verified
        || semctx_sql_index::capture(root)? != observed
        || optional_baseline(root)? != baseline
    {
        return Err("repository inputs changed during freshness capture".into());
    }
    #[cfg(unix)]
    let model_matches = match &target_model {
        Some(model) => model.still_matches(root),
        None => observe_empty_model(root).is_ok(),
    };
    #[cfg(not(unix))]
    let model_matches = observe_empty_model(root).is_ok();
    if !model_matches {
        return Err("semantic inputs changed during freshness capture".into());
    }
    Ok(SqlAssessment {
        status: status_report(seal)?,
        plane,
        prepared: expected,
    })
}

#[cfg(any(
    all(
        unix,
        any(
            feature = "unix-mcp-transition-authorization-proof",
            feature = "unix-mcp-deletion-authorization-proof"
        )
    ),
    all(
        windows,
        any(
            feature = "windows-mcp-transition-authorization-proof",
            feature = "windows-mcp-deletion-authorization-proof"
        )
    )
))]
#[derive(PartialEq)]
pub(crate) struct ControlAttestationSqlObservation {
    pub(crate) status: Value,
    pub(crate) attestation_set_hash: Option<String>,
    pub(crate) attestation_index: Option<String>,
    pub(crate) evidence: Value,
}

#[cfg(all(
    unix,
    any(
        feature = "unix-mcp-transition-authorization-proof",
        feature = "unix-mcp-deletion-authorization-proof"
    )
))]
pub(crate) fn observe_control_attestation_sql(
    root: &Path,
) -> Option<ControlAttestationSqlObservation> {
    use crate::anchored_local_read::{RetainedInput, same_snapshot};
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
    use semctx_index_snapshot::read_checkpointed_index_health_snapshot;
    use std::ffi::OsStr;

    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
    let root = anchor.root_path();
    let workspace = anchor.current_workspace().ok()?;
    let config_name = OsStr::new("config.json");
    let config = RetainedInput::open(workspace, config_name).ok()?;
    semctx_index_snapshot::checkpointed_database_path(root).ok()?;
    let handle = openat(
        workspace,
        "semctx.db",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .ok()?;
    let checkpoint = fstat(&handle).ok()?;
    if FileType::from_raw_mode(checkpoint.st_mode) != FileType::RegularFile
        || checkpoint.st_nlink != 1
    {
        return None;
    }
    let baseline = optional_baseline(root).ok()?;
    if baseline.is_some() {
        return None;
    }
    let semantic =
        semctx_index_publication::EmptySemanticRead::observe_at(anchor.current_workspace().ok()?)
            .ok()?;
    let git = semctx_verification_state_native::capture_recordable_git_observation(root).ok()?;
    let capture = semctx_sql_index::capture(root).ok()?;
    let mut config_projection =
        match semctx_config_projection::project_config(std::str::from_utf8(&config.bytes).ok()?) {
            semctx_config_projection::ConfigProjection::Parsed(projected) => projected.into_json(),
            _ => return None,
        };
    config_projection["repositoryRoot"] = json!(root.to_str()?);
    if capture["config"] != config_projection {
        return None;
    }
    let observed = assess_control_attestation_sql(
        root,
        &capture,
        &git.0,
        read_checkpointed_index_health_snapshot(root).ok()?,
    )?;
    if semctx_verification_state_native::capture_recordable_git_observation(root).ok()? != git
        || semctx_sql_index::capture(root).ok()? != capture
        || optional_baseline(root).ok()? != baseline
        || !semantic.still_matches_at(anchor.current_workspace().ok()?)
        || !config
            .matches(RetainedInput::open(anchor.current_workspace().ok()?, config_name).ok()?)
            .ok()?
        || !same_snapshot(&checkpoint, &fstat(&handle).ok()?)
        || !same_snapshot(
            &checkpoint,
            &statat(workspace, "semctx.db", AtFlags::SYMLINK_NOFOLLOW).ok()?,
        )
    {
        return None;
    }
    semctx_index_snapshot::checkpointed_database_path(root).ok()?;
    anchor.current_workspace().ok()?;
    Some(observed)
}

#[cfg(any(
    all(
        unix,
        any(
            feature = "unix-mcp-transition-authorization-proof",
            feature = "unix-mcp-deletion-authorization-proof"
        )
    ),
    all(
        windows,
        any(
            feature = "windows-mcp-transition-authorization-proof",
            feature = "windows-mcp-deletion-authorization-proof"
        )
    )
))]
pub(crate) fn assess_control_attestation_sql(
    root: &Path,
    capture: &Value,
    git: &Value,
    mut snapshot: semctx_index_snapshot::IndexHealthSnapshot,
) -> Option<ControlAttestationSqlObservation> {
    let indexed: Value = parse_meta(snapshot.control_index_snapshot.as_deref()).ok()?;
    let (status, attestation_set_hash, attestation_index, evidence) = if indexed["schemaVersion"]
        == 1
    {
        semctx_index_snapshot::decode_sql_facts(snapshot).ok()?;
        (
            json!({
                "verdict": "UNSEALED", "reasons": ["INDEX_SNAPSHOT_INVALID"],
                "freshnessSeal": null, "canRunHighRiskControl": false,
            }),
            None,
            None,
            Value::Null,
        )
    } else {
        let mut indexed: IndexedInputs = serde_json::from_value(indexed).ok()?;
        if !crate::index_v2_shared::canonical_recorded_time(&indexed.captured_at) {
            return None;
        }
        let attestation_set_hash = indexed.attestation_set_hash.take();
        if attestation_set_hash
            .as_ref()
            .is_some_and(|hash| !valid_digest(&json!(hash)))
        {
            return None;
        }
        let attestation_index = snapshot.attestation_index.take();
        let expected =
            semctx_sql_index::prepare_index(root, capture, &indexed.captured_at, &tool_version()?)
                .ok()?;
        let (seal, _) = assess_checkpointed_index(snapshot, indexed, &expected, git).ok()?;
        let status = status_report(seal).ok()?;
        let evidence = control_attestation_evidence(&status, &expected)?;
        (status, attestation_set_hash, attestation_index, evidence)
    };
    Some(ControlAttestationSqlObservation {
        status,
        attestation_set_hash,
        attestation_index,
        evidence,
    })
}

#[cfg(any(
    all(
        unix,
        any(
            feature = "unix-mcp-transition-authorization-proof",
            feature = "unix-mcp-deletion-authorization-proof"
        )
    ),
    all(
        windows,
        any(
            feature = "windows-mcp-transition-authorization-proof",
            feature = "windows-mcp-deletion-authorization-proof"
        )
    )
))]
fn control_attestation_evidence(
    status: &Value,
    expected: &semctx_sql_index::PreparedIndex,
) -> Option<Value> {
    if status["verdict"] != "FRESH" {
        return Some(Value::Null);
    }
    if status["freshnessSeal"] != expected.seal {
        return None;
    }
    expected.rows["evidence"].as_array()?;
    Some(expected.rows["evidence"].clone())
}

#[cfg(all(test, unix, feature = "unix-mcp-transition-authorization-proof"))]
#[test]
fn transition_uses_evidence_only_from_the_independently_prepared_fresh_generation() {
    let extract = json!([{"id": "evidence:account", "sourceKind": "code"}]);
    let seal = json!({
        "repositoryGraphHash": "sha256:independent",
        "indexedRepositoryGraphHash": "sha256:independent",
        "analysisInputHash": "sha256:analysis",
    });
    let expected = semctx_sql_index::PreparedIndex {
        rows: json!({"evidence": extract}),
        metadata: Default::default(),
        seal,
    };
    let mut observation = json!({"verdict": "FRESH", "freshnessSeal": expected.seal});
    assert_eq!(
        control_attestation_evidence(&observation, &expected),
        Some(extract)
    );

    let divergent_facts = json!({"evidence":[{"id":"evidence:other","sourceKind":"code"}],
        "graph":{"nodes":[],"edges":[]},"claims":[]});
    let divergent = semctx_index_publication::repository_facts_hash(&divergent_facts).unwrap();
    observation["freshnessSeal"]["repositoryGraphHash"] = json!(divergent);
    observation["freshnessSeal"]["indexedRepositoryGraphHash"] = json!(divergent);
    assert_eq!(control_attestation_evidence(&observation, &expected), None);

    observation["verdict"] = json!("STALE");
    assert_eq!(
        control_attestation_evidence(&observation, &expected),
        Some(Value::Null)
    );
}
