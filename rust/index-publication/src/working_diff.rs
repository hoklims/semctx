use std::collections::BTreeMap;
use std::fs::{File, Metadata, symlink_metadata};
use std::io::Read;
use std::path::Path;

use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::publication::{domain_hash, hash_bytes, status_entries};
use crate::{PublicationGit, SealError, hexadecimal};

const MAX_FILE_BYTES: u64 = 1024 * 1024;
#[derive(Clone, Copy)]
enum TrackedEvidence<'a> {
    None,
    PythonReplacement(&'a BTreeMap<&'a str, &'a str>),
    LegacyExcludedPythonEdit,
    StagedSql(&'a str),
}

const GITIGNORE_BEFORE_SETUP: &[u8] = b".semctx/\n";
const GITIGNORE_AFTER_SETUP: &[u8] =
    b".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n";

pub fn observe_publication_git(
    root: &Path,
    git_status: &[u8],
    tracked_patch: &[u8],
) -> Result<PublicationGit, SealError> {
    observe_worktree(
        root,
        git_status,
        tracked_patch,
        None,
        TrackedEvidence::None,
        |_, _| None,
    )
}

pub fn observe_staged_sql_reconciliation_git(
    root: &Path,
    status: &[u8],
    patch: &[u8],
    path: &str,
) -> Result<PublicationGit, SealError> {
    observe_worktree(
        root,
        status,
        patch,
        None,
        TrackedEvidence::StagedSql(path),
        |_, _| None,
    )
}

pub fn observe_markdown_publication_git(
    root: &Path,
    git_status: &[u8],
    tracked_patch: &[u8],
    read_ordinary_markdown_base: impl FnMut(&str, &str) -> Option<Vec<u8>>,
) -> Result<PublicationGit, SealError> {
    observe_worktree(
        root,
        git_status,
        tracked_patch,
        None,
        TrackedEvidence::None,
        read_ordinary_markdown_base,
    )
}

pub fn observe_legacy_excluded_python_edit(
    root: &Path,
    status: &[u8],
    patch: &[u8],
) -> Result<PublicationGit, SealError> {
    observe_worktree(
        root,
        status,
        patch,
        None,
        TrackedEvidence::LegacyExcludedPythonEdit,
        |_, _| None,
    )
}

pub fn observe_setup_publication_git(
    root: &Path,
    git_status: &[u8],
    tracked_patch: &[u8],
) -> Result<PublicationGit, SealError> {
    let setup = generated_setup_files(root)?;
    observe_worktree(
        root,
        git_status,
        tracked_patch,
        Some(setup),
        TrackedEvidence::None,
        |_, _| None,
    )
}

pub(crate) fn observe_python_replacement_git(
    root: &Path,
    status: &[u8],
    patch: &[u8],
    source_digests: &BTreeMap<&str, &str>,
) -> Result<PublicationGit, SealError> {
    if !matches!(source_digests.len(), 1 | 2)
        || source_digests.keys().any(|path| !path.ends_with(".py"))
    {
        return Err(SealError::UnsupportedEvidence);
    }
    observe_worktree(
        root,
        status,
        patch,
        None,
        TrackedEvidence::PythonReplacement(source_digests),
        |_, _| None,
    )
}

fn observe_worktree(
    root: &Path,
    git_status: &[u8],
    tracked_patch: &[u8],
    mut setup_files: Option<BTreeMap<String, Vec<u8>>>,
    evidence: TrackedEvidence<'_>,
    mut read_ordinary_markdown_base: impl FnMut(&str, &str) -> Option<Vec<u8>>,
) -> Result<PublicationGit, SealError> {
    let (head_commit, records) = status_entries(git_status)?;
    let mut patches = patch_files(tracked_patch)?;
    if setup_files.is_some() && !patches.contains_key(".gitignore") {
        return Err(SealError::UnsupportedEvidence);
    }
    let mut entries = Vec::new();
    for record in records {
        if let Some(path) = record.strip_prefix("? ") {
            let bytes = setup_files
                .as_mut()
                .and_then(|files| files.remove(path))
                .ok_or(SealError::UnsupportedEvidence)?;
            entries.push((record, working_entry(record, path, &bytes)));
            continue;
        }
        let (path, head_blob, staged_blob) = modified_source(
            record,
            head_commit.len(),
            matches!(
                evidence,
                TrackedEvidence::PythonReplacement(_) | TrackedEvidence::StagedSql(_)
            ),
        )?;
        let (old_blob, new_blob) = patches.remove(path).ok_or(SealError::UnsupportedEvidence)?;
        if old_blob != head_blob
            || new_blob == old_blob
            || staged_blob.is_some_and(|blob| new_blob != blob)
        {
            return Err(SealError::UnsupportedEvidence);
        }
        let python_digest = match evidence {
            TrackedEvidence::StagedSql(expected)
                if path != expected || !path.ends_with(".sql") || staged_blob.is_none() =>
            {
                return Err(SealError::UnsupportedEvidence);
            }
            TrackedEvidence::PythonReplacement(digests) => {
                Some(digests.get(path).ok_or(SealError::UnsupportedEvidence)?)
            }
            TrackedEvidence::LegacyExcludedPythonEdit if !path.ends_with(".py") => {
                return Err(SealError::UnsupportedEvidence);
            }
            _ => None,
        };
        if matches!(evidence, TrackedEvidence::None)
            && !allowed_tracked_path(path, setup_files.is_some())
        {
            if setup_files.is_some() || !path.ends_with(".md") && !path.ends_with(".mdx") {
                return Err(SealError::UnsupportedEvidence);
            }
            let old_bytes = read_ordinary_markdown_base(path, old_blob)
                .ok_or(SealError::UnsupportedEvidence)?;
            if git_blob(&old_bytes, head_commit.len()) != old_blob {
                return Err(SealError::UnsupportedEvidence);
            }
        }
        let bytes = working_source(root, path)?;
        if new_blob != git_blob(&bytes, head_commit.len())
            || python_digest
                .is_some_and(|digest| *digest != format!("{:x}", Sha256::digest(&bytes)))
        {
            return Err(SealError::UnsupportedEvidence);
        }
        if setup_files.is_some()
            && (old_blob != git_blob(GITIGNORE_BEFORE_SETUP, head_commit.len())
                || bytes != GITIGNORE_AFTER_SETUP)
        {
            return Err(SealError::UnsupportedEvidence);
        }
        let entry = if staged_blob.is_some() {
            json!({"record": record, "workingFile": null})
        } else {
            working_entry(record, path, &bytes)
        };
        entries.push((record, entry));
    }
    let wrong_scope = match evidence {
        TrackedEvidence::None => false,
        TrackedEvidence::PythonReplacement(digests) => entries.len() != digests.len(),
        TrackedEvidence::LegacyExcludedPythonEdit | TrackedEvidence::StagedSql(_) => {
            entries.len() != 1
        }
    };
    if !patches.is_empty() || wrong_scope {
        return Err(SealError::UnsupportedEvidence);
    }
    entries.sort_unstable_by_key(|(record, _)| *record);
    let entries: Vec<_> = entries.into_iter().map(|(_, entry)| entry).collect();
    Ok(PublicationGit {
        head_commit: head_commit.to_owned(),
        working_diff_hash: domain_hash("working-diff", &json!({"entries": entries}))?,
    })
}

fn working_entry(record: &str, path: &str, bytes: &[u8]) -> Value {
    json!({
        "record": record,
        "workingFile": {
            "path": path,
            "kind": "file",
            "mode": "100644",
            "contentHash": hash_bytes("working-file-content", bytes),
        }
    })
}

fn generated_setup_files(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, SealError> {
    let config_path = ".semctx/config.json";
    let config_bytes = working_source(root, config_path)?;
    let config: Value =
        serde_json::from_slice(&config_bytes).map_err(|_| SealError::UnsupportedEvidence)?;
    let default_config: Value = serde_json::from_str(include_str!(
        "../../../packages/core/src/config-defaults-v1.json"
    ))
    .map_err(|_| SealError::UnsupportedEvidence)?;
    if config != default_config {
        return Err(SealError::UnsupportedEvidence);
    }
    let scaffold: BTreeMap<String, String> = serde_json::from_str(include_str!(
        "../../../packages/semantic-engine/src/scaffold-files.json"
    ))
    .map_err(|_| SealError::UnsupportedEvidence)?;
    let mut generated = BTreeMap::from([(config_path.to_owned(), config_bytes)]);
    for (name, expected) in scaffold {
        let path = format!(".semctx/semantic/{name}");
        let bytes = working_source(root, &path)?;
        if bytes != expected.as_bytes() {
            return Err(SealError::UnsupportedEvidence);
        }
        generated.insert(path, bytes);
    }
    Ok(generated)
}

fn modified_source(
    record: &str,
    object_id_length: usize,
    allow_staged: bool,
) -> Result<(&str, &str, Option<&str>), SealError> {
    let (status, record) = record
        .strip_prefix("1 ")
        .and_then(|record| record.split_once(' '))
        .ok_or(SealError::UnsupportedEvidence)?;
    let staged = match status {
        ".M" => false,
        "M." if allow_staged => true,
        _ => return Err(SealError::UnsupportedEvidence),
    };
    let (head_blob, tail) = record
        .strip_prefix("N... 100644 100644 100644 ")
        .and_then(|tail| tail.split_once(' '))
        .ok_or(SealError::UnsupportedEvidence)?;
    let (index_blob, path) = tail.split_once(' ').ok_or(SealError::UnsupportedEvidence)?;
    if (head_blob != index_blob) != staged
        || head_blob.len() != object_id_length
        || index_blob.len() != object_id_length
        || !hexadecimal(head_blob)
        || !hexadecimal(index_blob)
        || !safe_path(path)
    {
        return Err(SealError::UnsupportedEvidence);
    }
    Ok((path, head_blob, staged.then_some(index_blob)))
}

fn allowed_tracked_path(path: &str, setup: bool) -> bool {
    if setup {
        path == ".gitignore"
    } else {
        path.rsplit_once('.')
            .is_some_and(|(_, extension)| matches!(extension, "sql" | "ts" | "tsx" | "mts" | "cts"))
    }
}

fn safe_path(path: &str) -> bool {
    path.split('/').all(|segment| {
        !segment.is_empty()
            && !segment.ends_with('.')
            && !matches!(segment, ".git" | ".semctx")
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    })
}

fn patch_files(patch: &[u8]) -> Result<BTreeMap<&str, (&str, &str)>, SealError> {
    let mut files = BTreeMap::new();
    if patch.is_empty() {
        return Ok(files);
    }
    let patch = std::str::from_utf8(patch).map_err(|_| SealError::UnsupportedEvidence)?;
    let patch = patch
        .strip_prefix("diff --git ")
        .ok_or(SealError::UnsupportedEvidence)?;
    for section in patch.split("\ndiff --git ") {
        let mut lines = section.splitn(5, '\n');
        let (left, right) = lines
            .next()
            .and_then(|line| line.split_once(' '))
            .ok_or(SealError::UnsupportedEvidence)?;
        let path = left
            .strip_prefix("a/")
            .ok_or(SealError::UnsupportedEvidence)?;
        let blobs = lines
            .next()
            .and_then(|line| line.strip_prefix("index "))
            .and_then(|ids| ids.strip_suffix(" 100644"))
            .and_then(|ids| ids.split_once(".."))
            .ok_or(SealError::UnsupportedEvidence)?;
        if !safe_path(path)
            || right.strip_prefix("b/") != Some(path)
            || lines.next().and_then(|line| line.strip_prefix("--- ")) != Some(left)
            || lines.next().and_then(|line| line.strip_prefix("+++ ")) != Some(right)
            || !lines.next().is_some_and(|body| body.starts_with("@@ "))
            || files.insert(path, blobs).is_some()
        {
            return Err(SealError::UnsupportedEvidence);
        }
    }
    Ok(files)
}

fn working_source(root: &Path, path: &str) -> Result<Vec<u8>, SealError> {
    let mut absolute = root.to_path_buf();
    let mut components = path.split('/').peekable();
    while let Some(component) = components.next() {
        absolute.push(component);
        let metadata = symlink_metadata(&absolute).map_err(|_| SealError::UnsupportedEvidence)?;
        let expected_type = if components.peek().is_some() {
            metadata.is_dir()
        } else {
            regular_mode(&metadata)
        };
        if is_link(&metadata) || !expected_type {
            return Err(SealError::UnsupportedEvidence);
        }
    }
    let mut bytes = Vec::new();
    File::open(absolute)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| SealError::UnsupportedEvidence)?;
    if bytes.len() as u64 > MAX_FILE_BYTES
        || bytes.contains(&0)
        || bytes.contains(&b'\r')
        || std::str::from_utf8(&bytes).is_err()
    {
        return Err(SealError::UnsupportedEvidence);
    }
    Ok(bytes)
}

fn regular_mode(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 != 0 {
            return false;
        }
    }
    metadata.is_file()
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

fn git_blob(bytes: &[u8], object_id_length: usize) -> String {
    let header = format!("blob {}\0", bytes.len());
    if object_id_length == 40 {
        format!(
            "{:x}",
            Sha1::new()
                .chain_update(header)
                .chain_update(bytes)
                .finalize()
        )
    } else {
        format!(
            "{:x}",
            Sha256::new()
                .chain_update(header)
                .chain_update(bytes)
                .finalize()
        )
    }
}
