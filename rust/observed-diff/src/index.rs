use crate::observe_diff;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

#[derive(Debug, PartialEq, Eq)]
pub enum ObservedIndexError {
    Patch(String),
    DuplicateHunk,
    CanonicalEncoding(String),
}

pub fn observed_index_from_patch(
    repository_identity: &str,
    working_diff_hash: Option<&str>,
    patch: &[u8],
) -> Result<Value, ObservedIndexError> {
    let mut hunks = observe_diff(repository_identity, patch).map_err(ObservedIndexError::Patch)?;
    hunks.sort_unstable_by(|left, right| left.identity.cmp(&right.identity));
    if hunks
        .windows(2)
        .any(|pair| pair[0].identity == pair[1].identity)
    {
        return Err(ObservedIndexError::DuplicateHunk);
    }

    let transports: Vec<_> = hunks
        .into_iter()
        .map(|hunk| {
            json!({
                "schemaVersion": 1,
                "repositoryIdentity": repository_identity,
                "normalizedPath": hunk.path,
                "oldRange": { "start": hunk.range.old.start, "lines": hunk.range.old.lines },
                "newRange": { "start": hunk.range.new.start, "lines": hunk.range.new.lines },
                "oldBlobId": hunk.old_blob,
                "newBlobId": hunk.new_blob,
                "rawHunkBytes": { "encoding": "base64", "value": STANDARD.encode(hunk.raw_bytes) },
                "identity": hunk.identity,
            })
        })
        .collect();
    let mut index = json!({
        "schemaVersion": 1,
        "repositoryIdentity": repository_identity,
        "workingDiffHash": working_diff_hash,
        "hunks": transports,
    });
    let digest = digest_canonical(&index).map_err(ObservedIndexError::CanonicalEncoding)?;
    index["indexHash"] = Value::String(digest);
    Ok(index)
}
