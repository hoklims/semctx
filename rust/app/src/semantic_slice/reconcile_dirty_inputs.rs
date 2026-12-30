use std::path::Path;

use semctx_canonical::digest_canonical;
use semctx_git_observation::{
    git_object_output, read_local_git_blob, stderr_is_only_crlf_conversion_warning,
};
#[cfg(all(windows, target_arch = "x86_64"))]
use semctx_index_snapshot::read_held_immutable_index as read_reconciliation_index;
#[cfg(unix)]
use semctx_index_snapshot::read_immutable_checkpointed_index as read_reconciliation_index;
use semctx_verification_state_native::capture_dirty_git_observation;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const LIMIT: usize = 1024 * 1024;
const COMPANION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

pub(super) fn is_reconcilable_path(path: &str) -> bool {
    path.ends_with(".sql") || path.ends_with(".rs")
}

fn is_safe_rel_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path.split('/').all(|segment| {
            !matches!(segment, "" | "." | "..")
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
}

pub(super) fn is_rust_v2_repo(root: &Path) -> bool {
    crate::index_repository::load_config_json(root)
        .is_some_and(|config| config["version"] == 2 && config["languages"]["rust"] == "on")
}

fn rust_companion_command() -> Option<std::process::Command> {
    let executable = std::env::current_exe().ok()?;
    let executable = std::fs::canonicalize(&executable).unwrap_or(executable);
    let directory = executable.parent()?;
    let path = directory.join(format!(
        "semctx-typescript-indexer{}",
        std::env::consts::EXE_SUFFIX
    ));
    if !path.is_file() {
        return None;
    }
    let mut command = std::process::Command::new(path);
    command.current_dir(directory);
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper == "NODE_OPTIONS" || upper == "BUN_CONFIG_FILE" || upper.starts_with("BUN_") {
            command.env_remove(name);
        }
    }
    Some(command)
}

fn valid_git_dir(root: &Path) -> bool {
    let git = root.join(".git");
    let Ok(metadata) = git.symlink_metadata() else {
        return false;
    };
    metadata.is_dir()
        && !metadata.file_type().is_symlink()
        && git.join("commondir").symlink_metadata().is_err()
}

fn synthetic_add_patch(path: &str, bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let had_final_newline = text.ends_with('\n');
    let lines: Vec<&str> = if text.is_empty() {
        Vec::new()
    } else {
        text.strip_suffix('\n')
            .unwrap_or(text)
            .split('\n')
            .collect()
    };
    let mut body = String::new();
    for line in &lines {
        body.push('+');
        body.push_str(line);
        body.push('\n');
    }
    if !had_final_newline && !lines.is_empty() {
        body.push_str("\\ No newline at end of file\n");
    }
    let digest = format!("{:x}", Sha256::digest(bytes));
    Some(format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\nindex {}..{digest}\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n{body}",
        "0".repeat(40),
        lines.len(),
    ))
}

fn read_regular_file_bounded(root: &Path, rel_path: &str) -> Option<Vec<u8>> {
    if !is_safe_rel_path(rel_path) {
        return None;
    }
    let full = root.join(rel_path);
    let meta = full.symlink_metadata().ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() >= LIMIT as u64 {
        return None;
    }
    let bytes = std::fs::read(&full).ok()?;
    if bytes.contains(&0) || bytes.len() >= LIMIT {
        return None;
    }
    Some(bytes)
}

fn capture_rust_dirty_diff_once(root: &Path, head: &str) -> Option<Value> {
    if !valid_git_dir(root) {
        return None;
    }
    let identity = format!("repo:{}", root.file_name()?.to_str()?);
    let name_status = git_bytes(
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
    let untracked_raw = git_bytes(
        root,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?;
    if name_status.is_empty() && untracked_raw.is_empty() {
        return Some(json!({
            "repositoryIdentity": identity,
            "headCommit": head,
            "changes": [],
            "hunks": [],
            "workingDiffHash": digest_canonical(&json!({
                "domain": "SEMCTX_CANDIDATE_DIFF_V1",
                "changes": [],
                "observedHunkIds": [],
            })).ok()?,
        }));
    }

    let mut raw_changes: Vec<(String, Option<String>, String, Option<String>)> = Vec::new();
    let mut untracked_files: Vec<(String, Vec<u8>)> = Vec::new();
    if !name_status.is_empty() {
        let parts = std::str::from_utf8(&name_status)
            .ok()?
            .strip_suffix('\0')?
            .split('\0')
            .collect::<Vec<_>>();
        let mut idx = 0usize;
        while idx < parts.len() {
            let status = parts[idx];
            idx += 1;
            if status.starts_with('R') {
                let old_path = *parts.get(idx)?;
                let new_path = *parts.get(idx + 1)?;
                idx += 2;
                if !is_safe_rel_path(old_path) || !is_safe_rel_path(new_path) {
                    return None;
                }
                let old_bytes = git_bytes(root, &["show", &format!("{head}:{old_path}")])?;
                let new_bytes = read_regular_file_bounded(root, new_path)?;
                raw_changes.push((
                    "rename".to_owned(),
                    Some(old_path.to_owned()),
                    new_path.to_owned(),
                    Some(sha256(&old_bytes)),
                ));
                let _ = new_bytes;
                continue;
            }
            let path = *parts.get(idx)?;
            idx += 1;
            if !is_safe_rel_path(path) {
                return None;
            }
            match status {
                "A" => {
                    let new_bytes = read_regular_file_bounded(root, path)?;
                    raw_changes.push((
                        "add".to_owned(),
                        None,
                        path.to_owned(),
                        Some(sha256(&new_bytes)),
                    ));
                }
                "D" => {
                    let old_bytes = git_bytes(root, &["show", &format!("{head}:{path}")])?;
                    raw_changes.push((
                        "delete".to_owned(),
                        Some(path.to_owned()),
                        path.to_owned(),
                        Some(sha256(&old_bytes)),
                    ));
                }
                _ => {
                    let old_bytes = git_bytes(root, &["show", &format!("{head}:{path}")])?;
                    let new_bytes = read_regular_file_bounded(root, path)?;
                    let pair = format!("{}:{}", sha256(&old_bytes), sha256(&new_bytes));
                    raw_changes.push(("modify".to_owned(), Some(path.to_owned()), path.to_owned(), Some(pair)));
                }
            }
        }
    }
    if !untracked_raw.is_empty() {
        for path in std::str::from_utf8(&untracked_raw)
            .ok()?
            .split('\0')
            .filter(|entry| !entry.is_empty())
        {
            if !is_safe_rel_path(path) {
                return None;
            }
            let bytes = read_regular_file_bounded(root, path)?;
            raw_changes.push((
                "add".to_owned(),
                None,
                path.to_owned(),
                Some(sha256(&bytes)),
            ));
            untracked_files.push((path.to_owned(), bytes));
        }
    }

    let mut delete_indices: std::collections::BTreeMap<String, Vec<usize>> =
        std::collections::BTreeMap::new();
    let mut add_indices: std::collections::BTreeMap<String, Vec<usize>> =
        std::collections::BTreeMap::new();
    for (idx, (kind, _, _, digest)) in raw_changes.iter().enumerate() {
        let Some(digest) = digest.as_deref() else {
            continue;
        };
        if kind == "delete" {
            delete_indices.entry(digest.to_owned()).or_default().push(idx);
        } else if kind == "add" {
            add_indices.entry(digest.to_owned()).or_default().push(idx);
        }
    }
    let mut consumed = vec![false; raw_changes.len()];
    let mut changes: Vec<Value> = Vec::new();
    for (digest, deletes) in delete_indices {
        let Some(adds) = add_indices.get(&digest) else {
            continue;
        };
        if deletes.len() == 1 && adds.len() == 1 {
            let d = deletes[0];
            let a = adds[0];
            consumed[d] = true;
            consumed[a] = true;
            let old_path = raw_changes[d].1.as_deref()?;
            let new_path = raw_changes[a].2.as_str();
            changes.push(json!({
                "kind": "rename",
                "oldPath": old_path,
                "newPath": new_path,
                "oldSourceDigest": digest,
                "newSourceDigest": digest,
            }));
        }
    }
    for (idx, (kind, old_path, new_path, digest)) in raw_changes.into_iter().enumerate() {
        if consumed[idx] {
            continue;
        }
        let digest = digest?;
        match kind.as_str() {
            "add" => changes.push(json!({
                "kind": "add",
                "newPath": new_path,
                "newSourceDigest": digest,
            })),
            "delete" => changes.push(json!({
                "kind": "delete",
                "oldPath": old_path?,
                "oldSourceDigest": digest,
            })),
            "rename" => {
                let new_bytes = read_regular_file_bounded(root, &new_path)?;
                changes.push(json!({
                    "kind": "rename",
                    "oldPath": old_path?,
                    "newPath": new_path,
                    "oldSourceDigest": digest,
                    "newSourceDigest": sha256(&new_bytes),
                }));
            }
            _ => {
                let (old_digest, new_digest) = digest.split_once(':')?;
                changes.push(json!({
                    "kind": "modify",
                    "path": new_path,
                    "oldSourceDigest": old_digest,
                    "newSourceDigest": new_digest,
                }));
            }
        }
    }
    changes.sort_by(|left, right| {
        let key = |change: &Value| {
            let path = change["path"]
                .as_str()
                .or_else(|| change["oldPath"].as_str())
                .or_else(|| change["newPath"].as_str())
                .unwrap_or_default();
            let kind = change["kind"].as_str().unwrap_or_default();
            (path.to_owned(), kind.to_owned())
        };
        let (lp, lk) = key(left);
        let (rp, rk) = key(right);
        lp.encode_utf16()
            .cmp(rp.encode_utf16())
            .then_with(|| lk.encode_utf16().cmp(rk.encode_utf16()))
    });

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
    let mut hunk_values: Vec<Value> = semctx_observed_diff::observe_diff(&identity, &patch)
        .ok()?
        .into_iter()
        .map(|hunk| {
            json!({
                "schemaVersion": 1,
                "repositoryIdentity": identity,
                "normalizedPath": hunk.path,
                "oldRange": {"start": hunk.range.old.start, "lines": hunk.range.old.lines},
                "newRange": {"start": hunk.range.new.start, "lines": hunk.range.new.lines},
                "oldBlobId": hunk.old_blob,
                "newBlobId": hunk.new_blob,
                "identity": hunk.identity,
            })
        })
        .collect();
    for (path, bytes) in untracked_files {
        let synth = synthetic_add_patch(&path, &bytes)?;
        for hunk in semctx_observed_diff::observe_diff(&identity, synth.as_bytes()).ok()? {
            hunk_values.push(json!({
                "schemaVersion": 1,
                "repositoryIdentity": identity,
                "normalizedPath": hunk.path,
                "oldRange": {"start": hunk.range.old.start, "lines": hunk.range.old.lines},
                "newRange": {"start": hunk.range.new.start, "lines": hunk.range.new.lines},
                "oldBlobId": hunk.old_blob,
                "newBlobId": hunk.new_blob,
                "identity": hunk.identity,
            }));
        }
    }
    hunk_values.sort_by(|left, right| {
        left["identity"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(right["identity"].as_str().unwrap_or_default().encode_utf16())
    });
    let mut hunk_ids: Vec<&str> = hunk_values
        .iter()
        .filter_map(|hunk| hunk["identity"].as_str())
        .collect();
    hunk_ids.dedup();
    let working_diff_hash = digest_canonical(&json!({
        "domain": "SEMCTX_CANDIDATE_DIFF_V1",
        "changes": changes,
        "observedHunkIds": hunk_ids,
    }))
    .ok()?;
    Some(json!({
        "repositoryIdentity": identity,
        "headCommit": head,
        "changes": changes,
        "hunks": hunk_values,
        "workingDiffHash": working_diff_hash,
    }))
}

pub(super) fn capture_rust_dirty_diff(root: &Path, head: &str) -> Option<Value> {
    let first = capture_rust_dirty_diff_once(root, head)?;
    let second = capture_rust_dirty_diff_once(root, head)?;
    (first == second).then_some(first)
}

fn read_rust_head(root: &Path) -> Option<String> {
    let bytes = git_bytes(root, &["rev-parse", "--verify", "HEAD"])?;
    let head = std::str::from_utf8(&bytes).ok()?.trim();
    (!head.is_empty() && head.bytes().all(|b| b.is_ascii_hexdigit())).then(|| head.to_owned())
}

pub(super) fn reconstruct_rust_facts(root: &Path, task_id: Option<&str>) -> Option<Value> {
    let config = crate::index_repository::load_config_json(root)?;
    if config["version"] != 2 || config["languages"]["rust"] != "on" {
        return None;
    }
    let head = read_rust_head(root)?;
    let diff = capture_rust_dirty_diff(root, &head)?;
    if diff["changes"].as_array().is_none_or(Vec::is_empty) {
        return None;
    }
    let snapshot = semctx_index_snapshot::read_checkpointed_index_health_snapshot(root).ok()?;
    let indexed_raw = snapshot.control_index_snapshot.as_deref()?;
    let indexed: Value = serde_json::from_str(indexed_raw).ok()?;
    let rows = semctx_index_snapshot::decode_repository_facts(snapshot).ok()?;
    let repo_graph_hash = semctx_index_publication::repository_facts_hash(&rows).ok()?;
    if indexed["repositoryGraphHash"].is_string()
        && indexed["repositoryGraphHash"] != repo_graph_hash
    {
        return None;
    }
    let index_seal = digest_canonical(&json!({
        "domain": "SEMCTX_RECONCILIATION_INDEX_V1",
        "indexedSnapshot": indexed,
    }))
    .ok()?;
    let analyzer_config_hash = digest_canonical(&json!({
        "domain": "SEMCTX_ANALYZER_CONFIG_V1",
        "config": config,
    }))
    .ok()?;
    let (analysis_input_hash, post_image_rows, observation_unavailable) =
        match rust_companion_command() {
            Some(mut command) => {
                let request = json!({
                    "schemaVersion": 1,
                    "operation": "capture",
                    "config": config,
                    "workers": "auto",
                });
                match semctx_typescript_index::capture_native_analysis_inputs(
                    &mut command,
                    &request,
                    COMPANION_TIMEOUT,
                ) {
                    Ok(captured) => {
                        let extracted = rust_companion_command().and_then(|mut cmd| {
                            semctx_typescript_index::extract_native_analysis(
                                &mut cmd,
                                &captured.request,
                                COMPANION_TIMEOUT,
                            )
                            .ok()
                        });
                        match extracted {
                            Some(extracted) => (
                                Some(captured.input_hash),
                                extracted.rows,
                                false,
                            ),
                            None => (Some(captured.input_hash), Value::Null, true),
                        }
                    }
                    Err(_) => (None, Value::Null, true),
                }
            }
            None => (None, Value::Null, true),
        };
    let observed_model = crate::semantic_slice::ObservedModel::read(root).ok();
    let task_frame = task_id.and_then(|id| {
        read_reconciliation_index(root, |db| {
            semctx_index_write::read_checkpointed_task_frame(db, id)
        })
        .ok()
        .flatten()
    });
    let mut graph = crate::mcp_dispatch::control_graph::project(&rows, None)?;
    let graph_seal = digest_canonical(&graph).ok()?;
    let authored_unknowns: Vec<Value> = observed_model
        .as_ref()
        .map(|model| {
            model
                .model
                .nodes
                .values()
                .filter(|node| node["kind"] == "unknown")
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let authored_invariants: Vec<Value> = observed_model
        .as_ref()
        .map(|model| {
            model
                .model
                .nodes
                .values()
                .filter(|node| node["kind"] == "invariant")
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if !authored_unknowns.is_empty() {
        let _ = graph.as_object_mut();
    }
    let current_seal_hash = Value::Null;
    let verdict = "STALE";
    let identity = diff["repositoryIdentity"].clone();
    let working_diff_hash = diff["workingDiffHash"].clone();
    Some(json!({
        "language": "rust",
        "taskFrame": task_frame,
        "baselineRows": rows,
        "postImageRows": post_image_rows,
        "observationUnavailable": observation_unavailable,
        "authoredInvariants": authored_invariants,
        "authoredUnknowns": authored_unknowns,
        "current": {
            "repositoryIdentity": identity,
            "headCommit": head,
            "workingDiffHash": working_diff_hash,
            "indexFreshnessVerdict": verdict,
            "currentFreshnessSealHash": current_seal_hash,
        },
        "planningBaseline": {
            "schemaVersion": 1,
            "kind": "workspace_baseline",
            "planningCommit": indexed["headCommit"],
            "cleanliness": "FRESH",
            "freshnessSealHash": indexed["freshnessSealHash"],
            "workingDiffHash": indexed["workingDiffHash"],
            "semanticModelHash": indexed["semanticModelHash"],
            "analyzerConfigHash": analyzer_config_hash,
            "toolVersion": indexed["toolVersion"],
            "storeSchemaVersion": indexed["storeSchemaVersion"],
            "attestationSetHash": indexed["attestationSetHash"],
        },
        "indexSeal": index_seal,
        "graphSeal": graph_seal,
        "graph": graph,
        "changes": diff["changes"],
        "hunks": diff["hunks"],
        "stateCapture": {
            "git": {"headCommit": head, "workingDiffHash": working_diff_hash},
            "graphSeal": graph_seal,
            "indexSeal": index_seal,
            "semanticModelHash": indexed["semanticModelHash"],
            "analysisInputHash": analysis_input_hash,
            "analyzerConfigHash": analyzer_config_hash,
            "indexedSnapshot": indexed,
        },
    }))
}

#[derive(Clone, Copy)]
enum ReconciliationSource {
    Unstaged,
    #[cfg(all(windows, target_arch = "x86_64"))]
    WindowsEdit,
    #[cfg(unix)]
    Staged,
}

impl ReconciliationSource {
    fn git(self, root: &Path) -> Option<(Value, Vec<u8>)> {
        match self {
            Self::Unstaged => capture_dirty_git_observation(root).ok(),
            #[cfg(all(windows, target_arch = "x86_64"))]
            Self::WindowsEdit => Self::Unstaged.git(root),
            #[cfg(unix)]
            Self::Staged => {
                semctx_verification_state_native::capture_staged_git_observation(root).ok()
            }
        }
    }

    fn sql(self, root: &Path, _path: &str) -> Option<Value> {
        match self {
            Self::Unstaged => semctx_sql_index::capture(root).ok(),
            #[cfg(all(windows, target_arch = "x86_64"))]
            Self::WindowsEdit => {
                semctx_sql_index::capture_unstaged_sql_reconciliation(root, _path).ok()
            }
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
            #[cfg(all(windows, target_arch = "x86_64"))]
            Self::WindowsEdit => Self::Unstaged.working(root, status, patch, _path),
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
    if !is_reconcilable_path(path) || !path.ends_with(".sql") || !is_safe_rel_path(path) {
        return None;
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    let patch = match source {
        ReconciliationSource::WindowsEdit => {
            match semctx_sql_index::sql_reconciliation_diff(root, path, head).ok()? {
                semctx_sql_index::SqlReconciliationDiff::Modified(patch) => patch,
                _ => return None,
            }
        }
        _ => git_bytes(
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
        )?,
    };
    #[cfg(not(all(windows, target_arch = "x86_64")))]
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
    (result.status.success() && stderr_is_only_crlf_conversion_warning(&result.stderr))
        .then_some(result.stdout)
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
    #[cfg(any(unix, all(windows, target_arch = "x86_64")))]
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
            #[cfg(any(unix, all(windows, target_arch = "x86_64")))]
            Self::Capture => read_reconciliation_index(root, |db| {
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
            #[cfg(any(unix, all(windows, target_arch = "x86_64")))]
            Self::Capture => read_reconciliation_index(root, |db| {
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

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn reconstruct_cli_facts(root: &Path, task_id: &str) -> Option<Value> {
    use crate::anchored_local_read::windows::resume_database::HeldDatabase;

    // Keep the checkpoint and its parents pinned across both generation and task reads.
    let database = HeldDatabase::open(root).ok()?;
    let canonical = semctx_index_publication::canonical_repository_path(root).ok()?;
    database
        .read(root, || {
            let facts = reconstruct_facts(
                &canonical,
                GenerationCheck::Capture,
                Some(task_id),
                ReconciliationSource::WindowsEdit,
            );
            if semctx_index_publication::canonical_repository_path(root)
                .ok()
                .as_ref()
                != Some(&canonical)
            {
                return Ok(None);
            }
            Ok(facts)
        })
        .ok()?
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

fn committed_draft(root: &Path, head: &str) -> Option<(source_tree::ModelInputs, Value)> {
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
    Some((inputs, model))
}

fn require_default_config(current: &Value) -> Option<()> {
    let mut config = current["config"].clone();
    config.as_object_mut()?.shift_remove("repositoryRoot");
    let semctx_config_projection::ConfigProjection::Parsed(default) =
        semctx_config_projection::project_config(include_str!(
            "../../../assets/config-defaults-v1.json"
        ))
    else {
        return None;
    };
    if config != default.into_json() {
        return None;
    }
    Some(())
}

fn rebuilt_sql(
    root: &Path,
    generation: &GenerationCheck,
    head: &str,
    pristine: &Value,
    model: &Value,
) -> Option<(Value, semctx_sql_index::PreparedIndex)> {
    let indexed: Value = serde_json::from_str(&generation.indexed_snapshot(root)?).ok()?;
    let captured_at = indexed["capturedAt"]
        .as_str()
        .filter(|text| crate::index_read::canonical_recorded_time(text))?;
    let version = crate::index_read::tool_version()?;
    let stored = semctx_sql_index::reconstruct_authored_clean_index(
        root,
        pristine,
        captured_at,
        &version,
        model,
    )
    .ok()?;
    if stored.seal["indexedHeadCommit"] != head || indexed["attestationSetHash"] != Value::Null {
        return None;
    }
    Some((indexed, stored))
}

// A checkout warning on an empty patch is evidence only after every
// warned path and selected byte is verified against HEAD and the complete index is rebuilt.
#[cfg(all(windows, target_arch = "x86_64"))]
fn verify_warned_committed_paths(root: &Path, head: &str, warned: &[String]) -> Option<()> {
    let canonical = semctx_index_publication::canonical_repository_path(root).ok()?;
    for rel in warned {
        let segments: Vec<&str> = rel.split('/').collect();
        let (name, directories) = segments.split_last()?;
        let bytes = crate::anchored_local_read::windows::read_bounded(
            &canonical,
            directories,
            name,
            LIMIT as u64,
        )
        .ok()??;
        let text = std::str::from_utf8(&bytes).ok()?;
        require_committed_source(root, head, rel, text)?;
    }
    Some(())
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn restored_capture(root: &Path, path: &str, warned: &[String]) -> Option<Value> {
    use semctx_sql_index::SqlReconciliationDiff;
    use semctx_verification_state_native::capture_recordable_git_observation;
    if warned.is_empty() {
        return None;
    }
    let canonical = semctx_index_publication::canonical_repository_path(root).ok()?;
    let git = capture_recordable_git_observation(&canonical).ok()?;
    if !git.1.is_empty() || !no_verification_state(&canonical) {
        return None;
    }
    let head = git.0["headCommit"].as_str()?;
    verify_warned_committed_paths(&canonical, head, warned)?;
    let (inputs, model) = committed_draft(&canonical, head)?;
    let sql = semctx_sql_index::capture_restored_sql_reconciliation(&canonical, path).ok()?;
    require_default_config(&sql)?;
    let [file] = sql["files"].as_array()?.as_slice() else {
        return None;
    };
    if file["relPath"] != path || sql["trackedPatch"] != json!([]) {
        return None;
    }
    require_committed_source(&canonical, head, path, file["content"].as_str()?)?;
    let generation = GenerationCheck::Capture;
    let (indexed, stored) = rebuilt_sql(&canonical, &generation, head, &sql, &model)?;
    let (rows, _) = generation.read(&canonical, &stored, None, || {
        semctx_index_publication::canonical_repository_path(root)
            .ok()
            .as_ref()
            == Some(&canonical)
            && no_verification_state(&canonical)
            && source_tree::capture(&canonical).ok().as_ref() == Some(&inputs)
            && capture_recordable_git_observation(&canonical).ok().as_ref() == Some(&git)
            && semctx_sql_index::sql_reconciliation_diff(&canonical, path, head).ok()
                == Some(SqlReconciliationDiff::CheckoutWarning(warned.to_vec()))
            && verify_warned_committed_paths(&canonical, head, warned).is_some()
            && semctx_sql_index::capture_restored_sql_reconciliation(&canonical, path)
                .ok()
                .as_ref()
                == Some(&sql)
    })?;
    let config_hash =
        digest_canonical(&json!({"domain":"SEMCTX_ANALYZER_CONFIG_V1","config":sql["config"]}))
            .ok()?;
    let index_seal = digest_canonical(
        &json!({"domain":"SEMCTX_RECONCILIATION_INDEX_V1","indexedSnapshot":indexed}),
    )
    .ok()?;
    super::assemble_capture(
        &model,
        rows,
        &stored.seal,
        stored.metadata,
        config_hash,
        index_seal,
    )
}

fn reconstruct_facts(
    root: &Path,
    generation: GenerationCheck,
    task_id: Option<&str>,
    source: ReconciliationSource,
) -> Option<Value> {
    if is_rust_v2_repo(root) {
        return reconstruct_rust_facts(root, task_id);
    }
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
    let (inputs, model) = committed_draft(root, head)?;
    let current = source.sql(root, changed_path)?;
    require_default_config(&current)?;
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

    let (indexed, stored) = rebuilt_sql(root, &generation, head, &pristine, &model)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn git(root: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("no-global"))
            .env("LC_ALL", "C")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn rust_dirty_diff_tracks_modify_add_delete_rename_and_rejects_escapes() {
        assert!(is_reconcilable_path("src/lib.rs"));
        assert!(is_reconcilable_path("schema.sql"));
        assert!(!is_reconcilable_path("README.md"));
        assert!(!is_safe_rel_path("../escape.rs"));
        assert!(!is_safe_rel_path("/abs/lib.rs"));
        assert!(is_safe_rel_path("domain/src/reservation.rs"));

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        for (k, v) in [
            ("user.name", "Test"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git(root, &["config", k, v]);
        }
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        fs::write(root.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        fs::write(root.join("src/old.rs"), "pub fn moved() {}\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "base"]);
        let head = read_rust_head(root).unwrap();

        fs::write(root.join("src/a.rs"), "pub fn a() { let _ = 1; }\n").unwrap();
        fs::remove_file(root.join("src/b.rs")).unwrap();
        fs::rename(root.join("src/old.rs"), root.join("src/new.rs")).unwrap();
        fs::write(root.join("src/added.rs"), "pub fn added() {}\n").unwrap();

        let diff = capture_rust_dirty_diff(root, &head).unwrap();
        let kinds: Vec<_> = diff["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, vec!["modify", "add", "delete", "rename"]);
        assert!(diff["workingDiffHash"].as_str().unwrap().starts_with("sha256:"));
    }
}
