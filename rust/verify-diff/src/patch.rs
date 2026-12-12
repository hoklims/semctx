use crate::VerifyDiffError;
use semctx_observed_diff::{DiffHunk, observe_diff};
use std::collections::BTreeMap;

pub(super) type ModifiedFiles<'a> = BTreeMap<&'a str, Vec<DiffHunk>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndexHeader {
    Required,
    Optional,
}

pub(crate) fn modified_files(patch: &[u8]) -> Result<ModifiedFiles<'_>, VerifyDiffError> {
    parse_modified_files(patch, IndexHeader::Required)
}

pub(super) fn provided_modified_files(patch: &[u8]) -> Result<ModifiedFiles<'_>, VerifyDiffError> {
    if std::str::from_utf8(patch).is_ok_and(|text| {
        file_blocks(text).any(incomplete_text_block)
            && file_blocks(text).all(|block| {
                incomplete_text_block(block)
                    || parse_modified_files(block.as_bytes(), IndexHeader::Optional).is_ok()
            })
    }) {
        return Err(VerifyDiffError::MalformedProvidedPatch);
    }
    let files = parse_modified_files(patch, IndexHeader::Optional)?;
    if files.is_empty() {
        return Err(VerifyDiffError::UnsupportedPatch);
    }
    Ok(files)
}

fn parse_modified_files(
    patch: &[u8],
    index_header: IndexHeader,
) -> Result<ModifiedFiles<'_>, VerifyDiffError> {
    let patch = std::str::from_utf8(patch).map_err(|_| VerifyDiffError::UnsupportedPatch)?;
    let mut files = BTreeMap::new();
    if patch.is_empty() {
        return Ok(files);
    }

    for block in file_blocks(patch) {
        let (file, remainder) = block
            .split_once('\n')
            .ok_or(VerifyDiffError::UnsupportedPatch)?;
        let remainder = after_index_header(remainder, index_header)?;
        let mut lines = remainder.splitn(3, '\n');
        let (Some(old), Some(new), Some(body)) = (lines.next(), lines.next(), lines.next()) else {
            return Err(VerifyDiffError::UnsupportedPatch);
        };
        let path = old
            .strip_prefix("--- a/")
            .ok_or(VerifyDiffError::UnsupportedPatch)?;
        if !ordinary_path(path)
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

fn file_blocks(patch: &str) -> impl Iterator<Item = &str> {
    let starts = std::iter::once(0).chain(
        patch
            .match_indices("\ndiff --git ")
            .map(|(index, _)| index + 1),
    );
    let ends = starts.clone().skip(1).chain(std::iter::once(patch.len()));
    starts.zip(ends).map(|(start, end)| &patch[start..end])
}

fn incomplete_text_block(block: &str) -> bool {
    let mut lines = block.lines();
    let Some((old, new)) = lines
        .next()
        .and_then(|line| line.strip_prefix("diff --git a/"))
        .and_then(|line| line.split_once(" b/"))
    else {
        return false;
    };
    if old != new || !ordinary_path(old) {
        return false;
    }
    let Some(old_header) = lines.next() else {
        return true;
    };
    old_header.strip_prefix("--- a/") == Some(old)
        && lines.next().is_none_or(|line| line.starts_with("@@ -"))
}

fn ordinary_path(path: &str) -> bool {
    !path.is_empty()
        && path.bytes().all(|byte| matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b'/'))
        && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
}

fn after_index_header(remainder: &str, header: IndexHeader) -> Result<&str, VerifyDiffError> {
    if header == IndexHeader::Optional && !remainder.starts_with("index ") {
        return Ok(remainder);
    }
    let (index, content) = remainder
        .split_once('\n')
        .ok_or(VerifyDiffError::UnsupportedPatch)?;
    if !valid_index(index) {
        return Err(VerifyDiffError::UnsupportedPatch);
    }
    Ok(content)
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
