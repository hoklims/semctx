#[cfg(feature = "handoff-explain-preview")]
use std::collections::HashMap;
#[cfg(feature = "handoff-explain-preview")]
use std::fs;
#[cfg(feature = "handoff-explain-preview")]
use std::path::Path;
#[cfg(feature = "handoff-explain-preview")]
use std::sync::OnceLock;

#[cfg(feature = "handoff-explain-preview")]
use semctx_canonical::{canonical_json, digest_canonical};
#[cfg(feature = "handoff-explain-preview")]
use semctx_git_observation::{git_object_output, git_output, require_no_replacement_refs};
#[cfg(feature = "handoff-explain-preview")]
use semctx_index_publication::canonical_repository_path;
#[cfg(feature = "handoff-explain-preview")]
use semctx_index_snapshot::{ReadinessError, checkpointed_database_path};
#[cfg(feature = "handoff-explain-preview")]
use serde_json::{Value, json};
#[cfg(feature = "handoff-explain-preview")]
use sha2::{Digest, Sha256};

#[cfg(feature = "resume-v2-preview")]
pub(super) mod contract;
#[cfg(feature = "resume-v2-preview")]
mod coordinates;
#[cfg(feature = "handoff-explain-preview")]
use super::verify::reconciliation::reconcile_dirty_inputs;
#[cfg(feature = "resume-v2-preview")]
pub(super) mod planning_bundle;
#[cfg(feature = "handoff-explain-preview")]
mod project;
#[cfg(feature = "handoff-explain-preview")]
pub(super) mod reader;
pub(super) mod receipt;
#[cfg(feature = "handoff-explain-preview")]
use crate::mcp_dispatch::schema_shape::SchemaShape;

#[cfg(feature = "handoff-explain-preview")]
pub(crate) fn valid_arguments(arguments: &Value) -> bool {
    let request = &arguments["request"];
    arguments
        .as_object()
        .is_some_and(|fields| fields.len() == 2)
        && request.as_object().is_some_and(|fields| fields.len() == 2)
        && request["schemaVersion"].as_f64() == Some(1.0)
        && request["capsuleHash"].as_str().is_some_and(valid_hash)
}

pub(super) fn valid_hash(hash: &str) -> bool {
    hash.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

#[cfg(feature = "handoff-explain-preview")]
pub(crate) fn report(root: &Path, request: &Value) -> Option<Value> {
    static SHAPE: OnceLock<Option<SchemaShape>> = OnceLock::new();
    let schema = SHAPE
        .get_or_init(|| {
            let schema = serde_json::from_str(include_str!("handoff_explain/schema.json")).ok()?;
            SchemaShape::from_schema(schema).ok()
        })
        .as_ref()?;
    let hash = request["capsuleHash"]
        .as_str()
        .filter(|hash| valid_hash(hash))?;
    let read =
        || reader::read_stored_handoff(root, hash, |record| schema.validate(record, "").is_ok());
    let record = match read() {
        Ok(record) => record,
        Err(error) => {
            if read().err() != Some(error) {
                return None;
            }
            return Some(refusal(error.code()));
        }
    };
    #[cfg(windows)]
    let _workspace = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
    let bytes = canonical_json(&record).ok()?;
    if receipt::verify_handoff_v2_hashes(bytes.as_bytes(), hash).is_err() {
        return Some(refusal("ARTIFACT_INVALID"));
    }
    let identity = repository_identity(root)?;
    if record["capsule"]["repositoryIdentity"] != identity {
        return Some(refusal("WRONG_REPOSITORY"));
    }
    if has_blocking_db_state(root) {
        return None;
    }
    let before = capture_current_git_identity(root, &identity);
    let (verdict, seal_hash) = capture_status(root)?;
    let after = capture_current_git_identity(root, &identity);
    let current = match (before, after) {
        (Some(before), Some(after)) if before == after => json!({
            "repositoryIdentity": identity,
            "headCommit": before.head_commit,
            "workingDiffHash": before.working_diff_hash,
            "indexFreshnessVerdict": verdict,
            "currentFreshnessSealHash": seal_hash,
        }),
        _ => json!({
            "repositoryIdentity": identity,
            "headCommit": null,
            "workingDiffHash": null,
            "indexFreshnessVerdict": "UNSEALED",
            "currentFreshnessSealHash": null,
        }),
    };
    if read().ok().as_ref() != Some(&record) {
        return None;
    }
    let now = time::OffsetDateTime::now_utc()
        .format(time::macros::format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .ok()?;
    Some(
        project::explain_record(&record, hash, &current, &now)?
            .unwrap_or_else(|| refusal("BUDGET_EXCEEDED")),
    )
}

#[cfg(feature = "handoff-explain-preview")]
#[derive(PartialEq, Eq)]
pub(super) struct CurrentGitIdentity {
    pub(super) head_commit: String,
    pub(super) working_diff_hash: String,
    pub(super) repository_state_hash: String,
    pub(super) index_state_hash: String,
}

#[cfg(feature = "handoff-explain-preview")]
#[derive(Clone, PartialEq, Eq)]
enum SourceChange {
    Add {
        new_path: String,
        new_digest: String,
    },
    Modify {
        path: String,
        old_digest: String,
        new_digest: String,
    },
    Delete {
        old_path: String,
        old_digest: String,
    },
    Rename {
        old_path: String,
        new_path: String,
        old_digest: String,
        new_digest: String,
    },
}

#[cfg(feature = "handoff-explain-preview")]
impl SourceChange {
    fn observation_path(&self) -> &str {
        match self {
            Self::Add { new_path, .. } => new_path,
            Self::Modify { path, .. } => path,
            Self::Delete { old_path, .. } | Self::Rename { old_path, .. } => old_path,
        }
    }

    fn kind(&self) -> &str {
        match self {
            Self::Add { .. } => "add",
            Self::Modify { .. } => "modify",
            Self::Delete { .. } => "delete",
            Self::Rename { .. } => "rename",
        }
    }

    fn into_json(self) -> Value {
        match self {
            Self::Add {
                new_path,
                new_digest,
            } => json!({ "kind": "add", "newPath": new_path, "newSourceDigest": new_digest }),
            Self::Modify {
                path,
                old_digest,
                new_digest,
            } => json!({
                "kind": "modify", "path": path,
                "oldSourceDigest": old_digest, "newSourceDigest": new_digest,
            }),
            Self::Delete {
                old_path,
                old_digest,
            } => json!({ "kind": "delete", "oldPath": old_path, "oldSourceDigest": old_digest }),
            Self::Rename {
                old_path,
                new_path,
                old_digest,
                new_digest,
            } => json!({
                "kind": "rename", "oldPath": old_path, "newPath": new_path,
                "oldSourceDigest": old_digest, "newSourceDigest": new_digest,
            }),
        }
    }
}

#[cfg(all(feature = "handoff-explain-preview", feature = "resume-v2-preview"))]
pub(super) fn ordinary_git_identity(root: &Path) -> Option<String> {
    let git = root.join(".git");
    let metadata = git.symlink_metadata().ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }

    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || git.join("commondir").symlink_metadata().is_ok()
    {
        return None;
    }
    let canon;
    let name = match root.file_name().and_then(|name| name.to_str()) {
        Some(name) => name,
        None => {
            canon = canonical_repository_path(root).ok()?;
            canon.file_name()?.to_str()?
        }
    };
    Some(format!("repo:{name}"))
}

#[cfg(feature = "handoff-explain-preview")]
fn is_git_link(git: &Path) -> bool {
    let Ok(metadata) = git.symlink_metadata() else {
        return false;
    };
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

#[cfg(feature = "handoff-explain-preview")]
fn repository_identity(root: &Path) -> Option<String> {
    if is_git_link(&root.join(".git")) {
        return None;
    }
    let canon = canonical_repository_path(root).ok()?;
    if let Ok(output) = git_output(
        &canon,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        64 * 1024,
    ) && output.status.success()
        && let Ok(raw) = std::str::from_utf8(&output.stdout)
        && let Ok(common_dir) = canonical_repository_path(Path::new(raw.trim()))
        && let Some(name) = common_dir
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
        && !name.is_empty()
    {
        return Some(format!("repo:{name}"));
    }
    Some(format!("repo:{}", canon.file_name()?.to_str()?))
}

#[cfg(feature = "handoff-explain-preview")]
fn has_blocking_db_state(root: &Path) -> bool {
    matches!(
        checkpointed_database_path(root),
        Err(ReadinessError::ActiveSidecars | ReadinessError::ConfigInvalid)
    )
}

#[cfg(feature = "handoff-explain-preview")]
pub(super) fn capture_status(root: &Path) -> Option<(String, Value)> {
    match checkpointed_database_path(root) {
        Err(ReadinessError::ActiveSidecars | ReadinessError::ConfigInvalid) => return None,
        Err(ReadinessError::ConfigNotFound | ReadinessError::RepoNotIndexed) => {
            return Some(("UNSEALED".to_owned(), Value::Null));
        }
        Err(_) => return Some(("UNSEALED".to_owned(), Value::Null)),
        Ok(_) => {}
    }
    if let Some(status) = crate::index_read::mcp_status(root)
        && let Some(verdict) = status["verdict"].as_str()
    {
        return Some((
            verdict.to_owned(),
            status["freshnessSeal"]["sealHash"].clone(),
        ));
    }
    if let Some(current) = reconcile_dirty_inputs::reconstruct(root)
        && let Some(verdict) = current["indexFreshnessVerdict"].as_str()
    {
        return Some((
            verdict.to_owned(),
            current["currentFreshnessSealHash"].clone(),
        ));
    }
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if crate::index_repository::has_extractor() {
        let status = crate::index_repository::mcp_status(root);
        if let Some(verdict) = status["verdict"].as_str() {
            return Some((
                verdict.to_owned(),
                status["freshnessSeal"]["sealHash"].clone(),
            ));
        }
    }
    Some(("UNSEALED".to_owned(), Value::Null))
}

#[cfg(feature = "handoff-explain-preview")]
pub(super) fn capture_current_git_identity(
    root: &Path,
    identity: &str,
) -> Option<CurrentGitIdentity> {
    require_no_replacement_refs(root).ok()?;
    let state = semctx_verification_state_native::capture_verification_git_state(root).ok()?;
    let head_commit = state["headCommit"].as_str()?.to_owned();
    let repository_state_hash = state["repositoryStateHash"].as_str()?.to_owned();
    let index_state_hash = state["indexStateHash"].as_str()?.to_owned();
    let working_diff_hash = observed_working_diff_hash(root, identity)?;
    Some(CurrentGitIdentity {
        head_commit,
        working_diff_hash,
        repository_state_hash,
        index_state_hash,
    })
}

#[cfg(feature = "handoff-explain-preview")]
fn observed_working_diff_hash(root: &Path, identity: &str) -> Option<String> {
    const LIMIT: usize = 256 * 1024 * 1024;
    let run_bytes = |args: &[&str]| -> Option<Vec<u8>> {
        let output = git_object_output(root, args, LIMIT).ok()?;
        (output.status.success()
            && semctx_verification_state_native::stderr_is_only_crlf_conversion_warning(
                &output.stderr,
            ))
        .then_some(output.stdout)
    };
    let name_status = run_bytes(&[
        "-c",
        "diff.autoRefreshIndex=false",
        "diff",
        "--name-status",
        "-z",
        "--find-renames",
        "HEAD",
        "--",
        ".",
    ])?;
    let untracked_raw = run_bytes(&[
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        ".",
    ])?;
    if name_status.is_empty() && untracked_raw.is_empty() {
        return digest_canonical(&json!({
            "domain": "SEMCTX_CANDIDATE_DIFF_V1",
            "changes": [],
            "observedHunkIds": [],
        }))
        .ok();
    }

    let mut changes = Vec::new();
    let parts = std::str::from_utf8(&name_status)
        .ok()?
        .split('\0')
        .collect::<Vec<_>>();
    let mut index = 0;
    while index < parts.len() {
        let status = parts[index];
        index += 1;
        if status.is_empty() {
            continue;
        }
        if status.starts_with('R') {
            let old_path = normalize_rel_path(parts.get(index).copied()?)?;
            let new_path = normalize_rel_path(parts.get(index + 1).copied()?)?;
            index += 2;
            let old_digest = sha256_bytes(&run_bytes(&["show", &format!("HEAD:{old_path}")])?);
            let new_digest = sha256_bytes(&fs::read(root.join(&new_path)).ok()?);
            changes.push(SourceChange::Rename {
                old_path,
                new_path,
                old_digest,
                new_digest,
            });
            continue;
        }
        let path = normalize_rel_path(parts.get(index).copied()?)?;
        index += 1;
        match status {
            "A" => {
                let new_digest = sha256_bytes(&fs::read(root.join(&path)).ok()?);
                changes.push(SourceChange::Add {
                    new_path: path,
                    new_digest,
                });
            }
            "D" => {
                let old_digest = sha256_bytes(&run_bytes(&["show", &format!("HEAD:{path}")])?);
                changes.push(SourceChange::Delete {
                    old_path: path,
                    old_digest,
                });
            }
            _ => {
                let old_digest = sha256_bytes(&run_bytes(&["show", &format!("HEAD:{path}")])?);
                let new_digest = sha256_bytes(&fs::read(root.join(&path)).ok()?);
                changes.push(SourceChange::Modify {
                    path,
                    old_digest,
                    new_digest,
                });
            }
        }
    }

    let mut untracked_files = Vec::new();
    for raw_path in std::str::from_utf8(&untracked_raw)
        .ok()?
        .split('\0')
        .filter(|path| !path.is_empty())
    {
        let path = normalize_rel_path(raw_path)?;
        let bytes = fs::read(root.join(&path)).ok()?;
        let new_digest = sha256_bytes(&bytes);
        changes.push(SourceChange::Add {
            new_path: path.clone(),
            new_digest,
        });
        untracked_files.push((path, bytes));
    }

    let changes = infer_unstaged_renames(changes);
    let mut changes = changes;
    changes.sort_by(|left, right| {
        left.observation_path()
            .encode_utf16()
            .cmp(right.observation_path().encode_utf16())
            .then_with(|| left.kind().encode_utf16().cmp(right.kind().encode_utf16()))
    });

    let tracked_patch = run_bytes(&[
        "-c",
        "diff.autoRefreshIndex=false",
        "diff",
        "--binary",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "HEAD",
        "--",
        ".",
    ])?;
    let mut hunk_ids = semctx_observed_diff::observe_diff(identity, &tracked_patch)
        .ok()?
        .into_iter()
        .map(|hunk| hunk.identity)
        .collect::<Vec<_>>();
    for (path, bytes) in untracked_files {
        if bytes.contains(&0) {
            continue;
        }
        let patch = synthetic_add_patch(&path, &bytes)?;
        for hunk in semctx_observed_diff::observe_diff(identity, patch.as_bytes()).ok()? {
            hunk_ids.push(hunk.identity);
        }
    }
    hunk_ids.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    hunk_ids.dedup();

    digest_canonical(&json!({
        "domain": "SEMCTX_CANDIDATE_DIFF_V1",
        "changes": changes.into_iter().map(SourceChange::into_json).collect::<Vec<_>>(),
        "observedHunkIds": hunk_ids,
    }))
    .ok()
}

#[cfg(feature = "handoff-explain-preview")]
fn normalize_rel_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim().replace('\\', "/");
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return None;
    }
    Some(trimmed.strip_prefix("./").unwrap_or(&trimmed).to_owned())
}

#[cfg(feature = "handoff-explain-preview")]
fn infer_unstaged_renames(changes: Vec<SourceChange>) -> Vec<SourceChange> {
    let mut deletes_by_digest: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut adds_by_digest: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, change) in changes.iter().enumerate() {
        match change {
            SourceChange::Delete { old_digest, .. } => {
                deletes_by_digest.entry(old_digest).or_default().push(index);
            }
            SourceChange::Add { new_digest, .. } => {
                adds_by_digest.entry(new_digest).or_default().push(index);
            }
            SourceChange::Modify { .. } | SourceChange::Rename { .. } => {}
        }
    }
    let mut consumed = vec![false; changes.len()];
    let mut renames = Vec::new();
    for (digest, deletes) in deletes_by_digest {
        let Some(adds) = adds_by_digest.get(digest) else {
            continue;
        };
        if deletes.len() != 1 || adds.len() != 1 {
            continue;
        }
        let delete_index = deletes[0];
        let add_index = adds[0];
        consumed[delete_index] = true;
        consumed[add_index] = true;
        if let (
            SourceChange::Delete {
                old_path,
                old_digest,
            },
            SourceChange::Add {
                new_path,
                new_digest,
            },
        ) = (&changes[delete_index], &changes[add_index])
        {
            renames.push(SourceChange::Rename {
                old_path: old_path.clone(),
                new_path: new_path.clone(),
                old_digest: old_digest.clone(),
                new_digest: new_digest.clone(),
            });
        }
    }
    let mut result = changes
        .into_iter()
        .enumerate()
        .filter_map(|(index, change)| (!consumed[index]).then_some(change))
        .collect::<Vec<_>>();
    result.extend(renames);
    result
}

#[cfg(feature = "handoff-explain-preview")]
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

#[cfg(feature = "handoff-explain-preview")]
fn sha256_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

#[cfg(feature = "handoff-explain-preview")]
fn refusal(reason: &str) -> Value {
    json!({
        "schemaVersion":1,"kind":"control_continuation_result","operation":"explain",
        "status":"REFUSED","reasonCode":reason,"report":null,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use super::capture_current_git_identity;

    fn git(root: &std::path::Path, args: &[&str]) -> std::process::Output {
        let output = Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("no-global"))
            .env("LC_ALL", "C")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    #[test]
    fn autocrlf_conversion_warning_keeps_the_observed_head() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        git(root, &["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Semctx Test"),
            ("user.email", "semctx-test@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "true"),
        ] {
            git(root, &["config", key, value]);
        }
        fs::write(root.join("capacity.ts"), "export const capacity = 1;\n").unwrap();
        git(root, &["add", "--", "capacity.ts"]);
        git(root, &["commit", "-qm", "base"]);
        fs::write(root.join("capacity.ts"), "export const capacity = 2;\n").unwrap();
        let head = String::from_utf8(git(root, &["rev-parse", "--verify", "HEAD"]).stdout).unwrap();
        let head = head.trim();
        let Some(first) = capture_current_git_identity(root, "repo:fixture") else {
            panic!("current git identity");
        };
        assert!(super::capture_status(root).is_some());
        let Some(second) = capture_current_git_identity(root, "repo:fixture") else {
            panic!("stable git identity");
        };
        assert_eq!(first.head_commit, head);
        assert_eq!(second.head_commit, first.head_commit);
        assert_eq!(second.working_diff_hash, first.working_diff_hash);
        assert_eq!(second.repository_state_hash, first.repository_state_hash);
        assert_eq!(second.index_state_hash, first.index_state_hash);
    }

    #[test]
    fn rust_dirty_diff_reconstructs_stale_without_sql_fallback() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        git(root, &["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Semctx Test"),
            ("user.email", "semctx-test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git(root, &["config", key, value]);
        }
        fs::create_dir_all(root.join(".semctx")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join(".semctx/config.json"),
            r#"{"version":2,"selectionMode":"globs-v1","include":["**/*.rs"],"exclude":["**/target/**"],"languages":{"rust":"on"}}"#,
        )
        .unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn confirm() -> bool { true }\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "base"]);
        fs::write(root.join("src/lib.rs"), "pub fn confirm() -> bool { false }\n").unwrap();
        let identity = super::capture_current_git_identity(root, "repo:demo").unwrap();
        assert!(identity.working_diff_hash.starts_with("sha256:"));
        let report = super::project::explain_record(
            &serde_json::json!({
                "request": {
                    "planningBundle": {
                        "taskEnvelope": {
                            "compatibilityNotes": [],
                            "nonGoals": [],
                            "expectedBehaviorDelta": [],
                            "taskFrameSnapshot": {"descriptiveNonGoals": []},
                        },
                        "semanticChangeSet": {
                            "semanticExpectations": [],
                            "repositoryEditExpectations": [
                                {"editId": "e1", "kind": "modify", "path": "src/lib.rs"}
                            ],
                        },
                    }
                },
                "capsule": {
                    "repositoryIdentity": "repo:demo",
                    "observedCommit": identity.head_commit,
                    "observedWorkingDiffHash": identity.working_diff_hash,
                    "planningCommit": identity.head_commit,
                    "planningBundleHash": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                    "envelopeHash": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                    "changeSetHash": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                    "seals": {"baselineFreshnessSeal": "sha256:0000000000000000000000000000000000000000000000000000000000000000"},
                    "reconciliationReasonCodes": [],
                    "touchedCoordinateIds": ["sym:function:src/lib.rs:confirm"],
                    "nextValidTransition": {"kind": "verify_change"},
                }
            }),
            "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            &serde_json::json!({
                "repositoryIdentity": "repo:demo",
                "headCommit": identity.head_commit,
                "workingDiffHash": identity.working_diff_hash,
                "indexFreshnessVerdict": "STALE",
                "currentFreshnessSealHash": null,
            }),
            "2026-10-17T10:00:00.000Z",
        )
        .unwrap()
        .unwrap();
        assert_eq!(report["report"]["executionAuthority"], "none");
        assert_eq!(report["status"], "EXPLAINED");
    }
}
