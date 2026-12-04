use crate::VerifyDiffError;
use semctx_observed_diff::{DiffHunk, observe_diff};
use std::collections::BTreeMap;

pub(crate) fn modified_files(
    patch: &[u8],
) -> Result<BTreeMap<&str, Vec<DiffHunk>>, VerifyDiffError> {
    let patch = std::str::from_utf8(patch).map_err(|_| VerifyDiffError::UnsupportedPatch)?;
    let mut files = BTreeMap::new();
    if patch.is_empty() {
        return Ok(files);
    }

    let starts = std::iter::once(0).chain(
        patch
            .match_indices("\ndiff --git ")
            .map(|(index, _)| index + 1),
    );
    let ends = starts.clone().skip(1).chain(std::iter::once(patch.len()));
    for (start, end) in starts.zip(ends) {
        let block = &patch[start..end];
        let mut lines = block.splitn(5, '\n');
        let (Some(file), Some(index), Some(old), Some(new), Some(body)) = (
            lines.next(),
            lines.next(),
            lines.next(),
            lines.next(),
            lines.next(),
        ) else {
            return Err(VerifyDiffError::UnsupportedPatch);
        };
        let path = old
            .strip_prefix("--- a/")
            .ok_or(VerifyDiffError::UnsupportedPatch)?;
        if path.is_empty()
            || !path.bytes().all(|byte| matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b'/'))
            || path.split('/').any(|part| matches!(part, "" | "." | ".."))
            || !valid_index(index)
            || new != format!("+++ b/{path}")
            || file != format!("diff --git a/{path} b/{path}")
            || !body.ends_with('\n')
        {
            return Err(VerifyDiffError::UnsupportedPatch);
        }
        let mut hunks = observe_diff("repo:legacy-diff-projection", block.as_bytes())
            .map_err(|_| VerifyDiffError::UnsupportedPatch)?;
        hunks.sort_by_key(|hunk| hunk.raw_bytes.as_ptr() as usize);
        let mut remaining = body.as_bytes();
        let mut file_hunks = Vec::new();
        for hunk in hunks {
            if hunk.path != path || !remaining.starts_with(hunk.raw_bytes) {
                return Err(VerifyDiffError::UnsupportedPatch);
            }
            remaining = &remaining[hunk.raw_bytes.len()..];
            file_hunks.push(hunk.range);
        }
        if file_hunks.is_empty()
            || !remaining.is_empty()
            || files.insert(path, file_hunks).is_some()
        {
            return Err(VerifyDiffError::UnsupportedPatch);
        }
    }
    Ok(files)
}

fn valid_index(line: &str) -> bool {
    let Some((hashes, "100644" | "100755")) = line
        .strip_prefix("index ")
        .and_then(|line| line.split_once(' '))
    else {
        return false;
    };
    hashes.split_once("..").is_some_and(|(old, new)| {
        [old, new].iter().all(|oid| {
            (4..=64).contains(&oid.len())
                && oid
                    .bytes()
                    .all(|byte| matches!(byte, b'a'..=b'f' | b'0'..=b'9'))
        })
    })
}
