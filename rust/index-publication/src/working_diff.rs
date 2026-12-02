use std::collections::BTreeMap;
use std::fs::{File, Metadata, symlink_metadata};
use std::io::Read;
use std::path::Path;

use serde_json::json;
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::publication::{domain_hash, hash_bytes, status_entries};
use crate::{PublicationGit, SealError, hexadecimal};

const MAX_FILE_BYTES: u64 = 1024 * 1024;

pub fn observe_publication_git(
    root: &Path,
    git_status: &[u8],
    tracked_patch: &[u8],
) -> Result<PublicationGit, SealError> {
    let (head_commit, records) = status_entries(git_status)?;
    let mut patches = patch_files(tracked_patch)?;
    let mut entries = Vec::new();
    for record in records {
        let (path, head_blob) = modified_sql(record, head_commit.len())?;
        let (old_blob, new_blob) = patches.remove(path).ok_or(SealError::UnsupportedEvidence)?;
        if old_blob != head_blob || new_blob == old_blob {
            return Err(SealError::UnsupportedEvidence);
        }
        let bytes = working_sql(root, path)?;
        if new_blob != git_blob(&bytes, head_commit.len()) {
            return Err(SealError::UnsupportedEvidence);
        }
        entries.push((
            record,
            json!({
                "record": record,
                "workingFile": {
                    "path": path,
                    "kind": "file",
                    "mode": "100644",
                    "contentHash": hash_bytes("working-file-content", &bytes),
                }
            }),
        ));
    }
    if !patches.is_empty() {
        return Err(SealError::UnsupportedEvidence);
    }
    entries.sort_unstable_by_key(|(record, _)| *record);
    let entries: Vec<_> = entries.into_iter().map(|(_, entry)| entry).collect();
    Ok(PublicationGit {
        head_commit: head_commit.to_owned(),
        working_diff_hash: domain_hash("working-diff", &json!({"entries": entries}))?,
    })
}

fn modified_sql(record: &str, object_id_length: usize) -> Result<(&str, &str), SealError> {
    let (head_blob, tail) = record
        .strip_prefix("1 .M N... 100644 100644 100644 ")
        .and_then(|tail| tail.split_once(' '))
        .ok_or(SealError::UnsupportedEvidence)?;
    let (index_blob, path) = tail.split_once(' ').ok_or(SealError::UnsupportedEvidence)?;
    if head_blob != index_blob
        || head_blob.len() != object_id_length
        || !hexadecimal(head_blob)
        || !safe_sql_path(path)
    {
        return Err(SealError::UnsupportedEvidence);
    }
    Ok((path, head_blob))
}

fn safe_sql_path(path: &str) -> bool {
    path.ends_with(".sql")
        && path.split('/').all(|segment| {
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
        if !safe_sql_path(path)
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

fn working_sql(root: &Path, path: &str) -> Result<Vec<u8>, SealError> {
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
