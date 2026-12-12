use std::path::Path;

use semctx_canonical::digest_canonical;
use semctx_git_observation::{git_object_output, read_local_git_blob};
use semctx_verification_state_native::capture_dirty_git_observation;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const LIMIT: usize = 1024 * 1024;

#[derive(Clone, Copy)]
enum ReconciliationSource {
    Unstaged,
    #[cfg(unix)]
    Staged,
}

impl ReconciliationSource {
    fn git(self, root: &Path) -> Option<(Value, Vec<u8>)> {
        match self {
            Self::Unstaged => capture_dirty_git_observation(root).ok(),
            #[cfg(unix)]
            Self::Staged => {
                semctx_verification_state_native::capture_staged_git_observation(root).ok()
            }
        }
    }

    fn sql(self, root: &Path, _path: &str) -> Option<Value> {
        match self {
            Self::Unstaged => semctx_sql_index::capture(root).ok(),
            #[cfg(unix)]
            Self::Staged => semctx_sql_index::capture_staged_sql_reconciliation(root, _path).ok(),
        }
    }

    fn working(
        self,
        root: &Path,
        status: &[u8],
        patch: &[u8],
        _path: &str,
    ) -> Option<semctx_index_publication::PublicationGit> {
        match self {
            Self::Unstaged => {
                semctx_index_publication::observe_publication_git(root, status, patch).ok()
            }
            #[cfg(unix)]
            Self::Staged => semctx_index_publication::observe_staged_sql_reconciliation_git(
                root, status, patch, _path,
            )
            .ok(),
        }
    }
}

fn dirty_current_diff(root: &Path, source: ReconciliationSource) -> Option<Value> {
    let git = root.join(".git");
    let metadata = git.symlink_metadata().ok()?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || git.join("commondir").symlink_metadata().is_ok()
    {
        return None;
    }
    let identity = format!("repo:{}", root.file_name()?.to_str()?);
    let initial = source.git(root)?;
    let head = initial.0["headCommit"].as_str()?;
    let names = git_bytes(
        root,
        &[
            "diff",
            "--name-status",
            "-z",
            "--find-renames",
            head,
            "--",
            ".",
        ],
    )?;
    let names = std::str::from_utf8(&names).ok()?;
    let files = names.strip_suffix('\0')?.split('\0').collect::<Vec<_>>();
    let ["M", path] = files.as_slice() else {
        return None;
    };
    if !path.ends_with(".sql")
        || !path.split('/').all(|segment| {
            !matches!(segment, "" | "." | "..")
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
    {
        return None;
    }
    let patch = git_bytes(
        root,
        &[
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            head,
            "--",
            ".",
        ],
    )?;
    let hunks = semctx_observed_diff::observe_diff(&identity, &patch).ok()?;
    let old_blob = hunks.first()?.old_blob.as_deref()?;
    if hunks
        .iter()
        .any(|hunk| hunk.path != *path || hunk.old_blob.as_deref() != Some(old_blob))
    {
        return None;
    }

    let new_blob = git_bytes(root, &["hash-object", "--no-filters", "--", path])?;
    let new_blob = std::str::from_utf8(&new_blob)
        .ok()?
        .trim_end_matches(['\r', '\n']);
    if hunks
        .iter()
        .any(|hunk| hunk.new_blob.as_deref() != Some(new_blob))
    {
        return None;
    }

    let tree = git_bytes(
        root,
        &[
            "--literal-pathspecs",
            "ls-tree",
            "-z",
            "--full-tree",
            head,
            "--",
            path,
        ],
    )?;
    let record = std::str::from_utf8(&tree).ok()?.strip_suffix('\0')?;
    let (entry, tree_path) = record.split_once('\t')?;
    let fields = entry.split(' ').collect::<Vec<_>>();
    let [mode, "blob", object] = fields.as_slice() else {
        return None;
    };
    if tree_path != *path || !matches!(*mode, "100644" | "100755") || *object != old_blob {
        return None;
    }
    let old = read_local_git_blob(root, old_blob, LIMIT).ok()?;
    let captured = source.sql(root, path)?;
    let current = captured["files"]
        .as_array()?
        .iter()
        .find(|file| file["relPath"] == *path)?;
    let current = current["content"].as_str()?.as_bytes();
    if old.contains(&0) || current.contains(&0) || old == current || current.len() >= LIMIT {
        return None;
    }
    let mut identities = hunks
        .iter()
        .map(|hunk| hunk.identity.as_str())
        .collect::<Vec<_>>();
    identities.sort_unstable();
    identities.dedup();
    let changes = json!([{
        "kind":"modify","path":path,"oldSourceDigest":sha256(&old),"newSourceDigest":sha256(current),
    }]);
    let payload = json!({
        "domain":"SEMCTX_CANDIDATE_DIFF_V1",
        "changes":changes,
        "observedHunkIds":identities,
    });
    let working_diff = digest_canonical(&payload).ok()?;
    let final_observation = source.git(root)?;
    if initial != final_observation || source.sql(root, path).as_ref() != Some(&captured) {
        return None;
    }
    let mut observation = json!({"repositoryIdentity":identity,"headCommit":head,"workingDiffHash":working_diff,
        "changedPath":path,"previousContent":std::str::from_utf8(&old).ok()?,"trackedPatch":patch,"newSourceDigest":sha256(current)});
    if let [hunk] = hunks.as_slice() {
        observation["singleHunk"] = json!({
            "schemaVersion":1,"repositoryIdentity":identity,"normalizedPath":hunk.path,
            "oldRange":{"start":hunk.range.old.start,"lines":hunk.range.old.lines},
            "newRange":{"start":hunk.range.new.start,"lines":hunk.range.new.lines},
            "oldBlobId":hunk.old_blob,"newBlobId":hunk.new_blob,"rawHunkBytes":hunk.raw_bytes,"identity":hunk.identity,
        });
        observation["changes"] = changes;
    }
    Some(observation)
}

fn git_bytes(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let args: Vec<_> = ["-c", "diff.autoRefreshIndex=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let result = git_object_output(root, &args, LIMIT).ok()?;
    (result.status.success() && result.stderr.is_empty()).then_some(result.stdout)
}

fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

use super::super::super::{declaration, scanned_blocks, source_tree, trace, values};
use super::super::require_committed_source;

#[cfg(feature = "handoff-explain-preview")]
pub(in crate::semantic_slice) fn reconstruct(root: &Path) -> Option<Value> {
    reconstruct_resume_facts(root).map(|facts| facts["current"].clone())
}

fn no_verification_state(root: &Path) -> bool {
    root.join(".semctx/verification-state.json")
        .symlink_metadata()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

enum GenerationCheck {
    #[cfg(feature = "handoff-explain-preview")]
    Read,
    #[cfg(unix)]
    Capture,
}

impl GenerationCheck {
    fn indexed_snapshot(&self, root: &Path) -> Option<String> {
        match self {
            #[cfg(feature = "handoff-explain-preview")]
            Self::Read => {
                semctx_index_snapshot::read_checkpointed_index_health_snapshot(root)
                    .ok()?
                    .control_index_snapshot
            }
            #[cfg(unix)]
            Self::Capture => semctx_index_snapshot::read_immutable_checkpointed_index(root, |db| {
                let (metadata, _) = semctx_index_write::read_checkpointed_generation(db)?;
                Ok(metadata.get("control_index_snapshot_v1").cloned())
            })
            .ok()?,
        }
    }

    fn read(
        &self,
        root: &Path,
        expected: &semctx_sql_index::PreparedIndex,
        _task_id: Option<&str>,
        validate: impl FnOnce() -> bool,
    ) -> Option<(Value, Option<Value>)> {
        match self {
            #[cfg(feature = "handoff-explain-preview")]
            Self::Read => {
                let rows = crate::index_record::check_rebuilt_index(root, expected).ok()?;
                validate().then_some((rows, None))
            }
            #[cfg(unix)]
            Self::Capture => semctx_index_snapshot::read_immutable_checkpointed_index(root, |db| {
                let (metadata, raw) = semctx_index_write::read_checkpointed_generation(db)?;
                let rows =
                    crate::index_record::validate_sql_v2_generation(&metadata, raw, expected)?;
                let frame = _task_id
                    .map(|task_id| semctx_index_write::read_checkpointed_task_frame(db, task_id))
                    .transpose()?
                    .flatten();
                if !validate() {
                    return Err("reconciliation inputs changed after index read".into());
                }
                Ok((rows, frame))
            })
            .ok(),
        }
    }
}

#[cfg(feature = "handoff-explain-preview")]
pub(in crate::semantic_slice) fn reconstruct_resume_facts(root: &Path) -> Option<Value> {
    reconstruct_facts(
        root,
        GenerationCheck::Read,
        None,
        ReconciliationSource::Unstaged,
    )
}

#[cfg(all(
    unix,
    feature = "handoff-explain-preview",
    feature = "control-handoff-capture-cli-preview"
))]
pub(in crate::semantic_slice) fn reconstruct_capture_facts(root: &Path) -> Option<Value> {
    reconstruct_facts(
        root,
        GenerationCheck::Capture,
        None,
        ReconciliationSource::Unstaged,
    )
}

#[cfg(unix)]
pub(super) fn reconstruct_cli_facts(root: &Path, task_id: &str) -> Option<Value> {
    reconstruct_facts(
        root,
        GenerationCheck::Capture,
        Some(task_id),
        ReconciliationSource::Unstaged,
    )
    .or_else(|| {
        if std::env::vars_os().any(|(name, _)| {
            matches!(
                name.to_string_lossy().to_ascii_uppercase().as_str(),
                "GIT_INDEX_FILE"
                    | "GIT_DIR"
                    | "GIT_WORK_TREE"
                    | "GIT_COMMON_DIR"
                    | "GIT_OBJECT_DIRECTORY"
                    | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
            )
        }) {
            return None;
        }
        reconstruct_facts(
            root,
            GenerationCheck::Capture,
            Some(task_id),
            ReconciliationSource::Staged,
        )
    })
}

fn reconstruct_facts(
    root: &Path,
    generation: GenerationCheck,
    task_id: Option<&str>,
    source: ReconciliationSource,
) -> Option<Value> {
    if !no_verification_state(root) {
        return None;
    }
    #[cfg(unix)]
    let staged_index = match source {
        ReconciliationSource::Unstaged => None,
        ReconciliationSource::Staged => {
            Some(crate::anchored_local_read::read_git_index(root).ok()?)
        }
    };
    let patch = dirty_current_diff(root, source)?;
    let changed_path = patch["changedPath"].as_str()?;
    let git = source.git(root)?;
    let head = git.0["headCommit"].as_str()?;
    if patch["headCommit"] != head {
        return None;
    }
    let inputs = source_tree::capture(root).ok()?;
    if inputs.active.is_some() {
        return None;
    }
    let mut goal = None;
    let mut change = None;
    for (file, document) in &inputs.versioned {
        for mut block in scanned_blocks(file, document)? {
            match block["kind"].as_str()? {
                "goal" if goal.is_none() => goal = Some(trace::leveled_goal(&mut block, file)?),
                "change" if change.is_none() => {
                    let parsed = declaration(&block, file)?;
                    if parsed["lifecycle"] != "draft"
                        || [
                            "serves",
                            "preserves",
                            "requiresEvidence",
                            "openUnknowns",
                            "repositoryLinks",
                            "tags",
                        ]
                        .iter()
                        .any(|key| values(&parsed, key).next().is_some())
                    {
                        return None;
                    }
                    change = Some(parsed);
                }
                _ => return None,
            }
        }
    }
    let model = json!({"nodes":[goal?],"changes":[change?],"refinementRelations":[]});

    for item in model["nodes"]
        .as_array()?
        .iter()
        .chain(model["changes"].as_array()?)
    {
        let path = item["sourceRefs"][0]["file"].as_str()?;
        let source = inputs
            .versioned
            .iter()
            .find(|(file, _)| file == path)?
            .1
            .as_str();
        require_committed_source(root, head, path, source)?;
    }

    let current = source.sql(root, changed_path)?;
    let mut config = current["config"].clone();
    config.as_object_mut()?.shift_remove("repositoryRoot");
    let semctx_config_projection::ConfigProjection::Parsed(default) =
        semctx_config_projection::project_config(include_str!(
            "../../../../packages/core/src/config-defaults-v1.json"
        ))
    else {
        return None;
    };
    if config != default.into_json() {
        return None;
    }
    let mut pristine = current.clone();
    let mut files = pristine["files"].as_array_mut()?.iter_mut();
    let file = files.find(|file| file["relPath"] == patch["changedPath"])?;
    if sha256(file["content"].as_str()?.as_bytes()) != patch["newSourceDigest"].as_str()? {
        return None;
    }
    file["content"] = patch["previousContent"].clone();
    if !pristine["files"].as_array()?.iter().all(|file| {
        file["relPath"]
            .as_str()
            .is_some_and(|path| path.ends_with(".sql"))
    }) {
        return None;
    }
    let status: Vec<u8> = serde_json::from_value(current["gitStatus"].clone()).ok()?;
    let text = std::str::from_utf8(&status).ok()?;
    let mut clean_status = text
        .split_terminator('\0')
        .take_while(|line| line.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\0");
    clean_status.push('\0');
    if semctx_index_publication::observe_clean_status(clean_status.as_bytes()).ok()? != head {
        return None;
    }
    pristine["gitStatus"] = json!(clean_status.as_bytes());
    pristine["trackedPatch"] = json!([]);

    let indexed: Value = serde_json::from_str(&generation.indexed_snapshot(root)?).ok()?;
    let captured_at = indexed["capturedAt"]
        .as_str()
        .filter(|text| crate::index_read::canonical_recorded_time(text))?;
    let version = crate::index_read::tool_version()?;
    let stored = semctx_sql_index::reconstruct_authored_clean_index(
        root,
        &pristine,
        captured_at,
        &version,
        &model,
    )
    .ok()?;
    if stored.seal["indexedHeadCommit"] != head || indexed["attestationSetHash"] != Value::Null {
        return None;
    }
    let (rows, frame) = generation.read(root, &stored, task_id, || true)?;
    let mut graph = crate::mcp_dispatch::control_graph::project(&rows, Some(&model["nodes"][0]))?;
    graph["unsupported"] = json!([{
        "plane":"semantic", "sourceId": model["changes"][0]["id"],
        "sourceKind":"change", "reason":"control_support_artifact",
    }]);
    let graph_seal = digest_canonical(&graph).ok()?;
    let raw = stored.metadata.get("control_index_snapshot_v1")?;
    let trusted_index: Value = serde_json::from_str(raw).ok()?;
    let tracked: Vec<u8> = serde_json::from_value(current["trackedPatch"].clone()).ok()?;
    if patch["trackedPatch"] != current["trackedPatch"] {
        return None;
    }
    let working = source.working(root, &status, &tracked, changed_path)?;
    if working.head_commit != head {
        return None;
    }
    let mut fresh_values = trusted_index.clone();
    let analysis_input_hash = semctx_sql_index::analysis_input_hash(&current).ok()?;
    fresh_values["analysisInputHash"] = json!(analysis_input_hash);
    fresh_values["workingDiffHash"] = json!(working.working_diff_hash);
    let inputs_for_seal: semctx_index_publication::SealInput =
        serde_json::from_value(json!({"current":fresh_values,"indexed":trusted_index})).ok()?;
    let seal = semctx_index_publication::assemble_seal(&inputs_for_seal).ok()?;
    let status = crate::index_read::status_report(seal).ok()?;
    if status["verdict"] != "STALE"
        || status["reasons"] != json!(["ANALYSIS_INPUT_MISMATCH", "WORKING_DIFF_MISMATCH"])
        || source.git(root).as_ref() != Some(&git)
        || source.sql(root, changed_path).as_ref() != Some(&current)
        || dirty_current_diff(root, source).as_ref() != Some(&patch)
    {
        return None;
    }
    let local_inputs_match = || {
        if semctx_sql_index::revalidate_ordinary_local(root, &current).is_err()
            || source_tree::capture(root).ok().as_ref() != Some(&inputs)
            || !no_verification_state(root)
        {
            return false;
        }
        #[cfg(unix)]
        if staged_index.as_ref().is_some_and(|index| {
            crate::anchored_local_read::read_git_index(root)
                .and_then(|current| index.matches(current))
                .ok()
                != Some(true)
        }) {
            return false;
        }
        true
    };
    let (current_rows, current_frame) =
        generation.read(root, &stored, task_id, local_inputs_match)?;
    if rows != current_rows || frame != current_frame {
        return None;
    }
    let index_seal = digest_canonical(&json!({
        "domain":"SEMCTX_RECONCILIATION_INDEX_V1","indexedSnapshot":indexed,
    }))
    .ok()?;
    let analyzer_config_hash = digest_canonical(&json!({
        "domain":"SEMCTX_ANALYZER_CONFIG_V1","config":current["config"],
    }))
    .ok()?;
    Some(json!({
        "change":model["changes"][0],
        "taskFrame":frame,"sourceCapture":current,
        "current": {
            "repositoryIdentity":patch["repositoryIdentity"],"headCommit":head,
            "workingDiffHash":patch["workingDiffHash"],"indexFreshnessVerdict":status["verdict"],
            "currentFreshnessSealHash":status["freshnessSeal"]["sealHash"],
        },
        "planningBaseline":{
            "schemaVersion":1,"kind":"workspace_baseline",
            "planningCommit":head,"cleanliness":"FRESH",
            "freshnessSealHash":stored.seal["sealHash"],
            "workingDiffHash":indexed["workingDiffHash"],
            "semanticModelHash":indexed["semanticModelHash"],
            "analyzerConfigHash":analyzer_config_hash,
            "toolVersion":indexed["toolVersion"],"storeSchemaVersion":indexed["storeSchemaVersion"],
            "attestationSetHash":indexed["attestationSetHash"],
        },
        "indexSeal":index_seal,"graphSeal":graph_seal,"graph":graph,
        "singleHunk":patch["singleHunk"],"changes":patch["changes"],
        "stateCapture":{
            "git":{"headCommit":working.head_commit,"workingDiffHash":working.working_diff_hash},
            "graphSeal":graph_seal,"indexSeal":index_seal,"semanticModelHash":indexed["semanticModelHash"],
            "analysisInputHash":analysis_input_hash,"analyzerConfigHash":analyzer_config_hash,"indexedSnapshot":indexed,
        },
        "changeId":model["changes"][0]["id"],"changedPath":patch["changedPath"],
    }))
}
