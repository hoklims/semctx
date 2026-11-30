#![forbid(unsafe_code)]

mod index;

pub use index::{ObservedIndexError, observed_index_from_patch};

use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

#[derive(Default)]
struct FileState {
    paths: [Option<String>; 2],
    blobs: [Option<String>; 2],
}

struct Hunk {
    path: String,
    ranges: [[u32; 2]; 2],
    start: usize,
    consumed: [u32; 2],
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct DiffRange {
    pub start: u32,
    pub lines: u32,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub old: DiffRange,
    pub new: DiffRange,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ObservedHunk<'a> {
    pub path: String,
    pub range: DiffHunk,
    pub old_blob: Option<String>,
    pub new_blob: Option<String>,
    pub raw_bytes: &'a [u8],
    pub identity: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub hunks: Vec<DiffHunk>,
    pub whole_file: bool,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct HunkOrder {
    path: Vec<u16>,
    old_start: u32,
    new_start: u32,
}

pub fn observe_diff<'a>(
    repository: &str,
    bytes: &'a [u8],
) -> Result<Vec<ObservedHunk<'a>>, String> {
    parse_diff(repository, bytes)
}

pub fn project_unified_diff(bytes: &[u8]) -> Result<Vec<DiffFile>, String> {
    let observed = observe_diff("repo:legacy-diff-projection", bytes)?;
    let mut files: Vec<DiffFile> = Vec::new();
    for hunk in observed {
        if let Some(file) = files.last_mut()
            && file.path == hunk.path
        {
            file.hunks.push(hunk.range);
            continue;
        }
        files.push(DiffFile {
            path: hunk.path,
            hunks: vec![hunk.range],
            whole_file: false,
        });
    }
    for file in &mut files {
        file.hunks.sort_by_key(|hunk| {
            (
                hunk.old.start,
                hunk.new.start,
                hunk.old.lines,
                hunk.new.lines,
            )
        });
    }
    Ok(files)
}

fn parse_diff<'a>(repository: &str, bytes: &'a [u8]) -> Result<Vec<ObservedHunk<'a>>, String> {
    let mut file = FileState::default();
    let mut active = None;
    let mut observations = Vec::new();
    let mut offset = 0;

    for raw_line in bytes.split_inclusive(|byte| *byte == b'\n') {
        let start = offset;
        offset += raw_line.len();
        let line = raw_line
            .strip_suffix(b"\n")
            .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
            .unwrap_or(raw_line);

        if let Some(hunk) = active.as_mut() {
            if consume_hunk_line(hunk, line)? {
                continue;
            }
            if let Some(hunk) = active.take() {
                observations.push(finish_hunk(hunk, &file, repository, bytes, start)?);
            }
        }

        if line.starts_with(b"diff --git ") {
            file = FileState::default();
        } else if line.starts_with(b"index ") {
            if let Some(blobs) = index_blobs(metadata(line)?) {
                file.blobs = blobs;
            }
        } else if line.starts_with(b"--- ") || line.starts_with(b"+++ ") {
            let side = usize::from(line[0] == b'+');
            file.paths[side] = header_path(metadata(line)?, side)?;
            if file.paths[side].is_none() {
                file.blobs[side] = None;
            }
        } else if line.starts_with(b"@@ ") {
            active = Some(start_hunk(metadata(line)?, &file, start)?);
        }
    }

    if let Some(hunk) = active {
        observations.push(finish_hunk(hunk, &file, repository, bytes, bytes.len())?);
    }
    observations.sort_by(|(left, left_hunk), (right, right_hunk)| {
        left.cmp(right)
            .then_with(|| left_hunk.identity.cmp(&right_hunk.identity))
    });
    Ok(observations
        .into_iter()
        .map(|(_, observation)| observation)
        .collect())
}

fn metadata(line: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(line)
        .map_err(|_| "TypeError: The encoded data was not valid for encoding utf-8".into())
}

fn consume_hunk_line(hunk: &mut Hunk, line: &[u8]) -> Result<bool, String> {
    if line.starts_with(b"\\") {
        if line == b"\\ No newline at end of file" {
            return Ok(true);
        }
        return Err(format!(
            "Error: invalid observed diff no-newline marker for {}",
            hunk.path
        ));
    }
    if hunk.complete() {
        return Ok(false);
    }
    let increments = match line.first() {
        Some(b' ') => [true, true],
        Some(b'-') => [true, false],
        Some(b'+') => [false, true],
        _ => {
            return Err(format!(
                "Error: invalid observed diff hunk body marker for {}",
                hunk.path
            ));
        }
    };
    for (side, increment) in increments.into_iter().enumerate() {
        if increment {
            if hunk.consumed[side] == hunk.ranges[side][1] {
                return Err(format!(
                    "Error: observed diff hunk body exceeds declared ranges for {}",
                    hunk.path
                ));
            }
            hunk.consumed[side] += 1;
        }
    }
    Ok(true)
}

impl Hunk {
    fn complete(&self) -> bool {
        self.consumed == [self.ranges[0][1], self.ranges[1][1]]
    }
}

fn header_path(line: &str, side: usize) -> Result<Option<String>, String> {
    let value = &line[4..];
    if value == "/dev/null" {
        return Ok(None);
    }
    let prefix = ["a/", "b/"][side];
    let header = ["---", "+++"][side];
    let value = value.strip_prefix(prefix).ok_or_else(|| {
        format!("Error: observed diff {header} path must use {prefix} or /dev/null")
    })?;
    let path: String = value.replace('\\', "/").nfc().collect();
    let bytes = path.as_bytes();
    let drive = bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':');
    if drive
        || path
            .split('/')
            .any(|segment| matches!(segment, "" | "." | ".."))
    {
        return Err(
            "Error: observed diff path must be a non-empty repository-relative normalized path"
                .into(),
        );
    }
    Ok(Some(path))
}

fn index_blobs(line: &str) -> Option<[Option<String>; 2]> {
    let pair = line[6..].split(is_js_whitespace).next()?;
    let (old, new) = pair.split_once("..")?;
    let valid =
        |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !valid(old) || !valid(new) {
        return None;
    }
    Some([old, new].map(|value| value.bytes().any(|byte| byte != b'0').then(|| value.into())))
}

fn is_js_whitespace(ch: char) -> bool {
    matches!(ch, '\u{0009}'..='\u{000d}' | ' ' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn start_hunk(line: &str, file: &FileState, start: usize) -> Result<Hunk, String> {
    let invalid = || "Error: invalid unified diff hunk header".to_string();
    let (old, remaining) = line
        .strip_prefix("@@ -")
        .and_then(|line| line.split_once(" +"))
        .ok_or_else(invalid)?;
    let (new, _) = remaining.split_once(" @@").ok_or_else(invalid)?;
    let old = range_parts(old).ok_or_else(invalid)?;
    let new = range_parts(new).ok_or_else(invalid)?;
    let path = file.paths[1]
        .as_ref()
        .or(file.paths[0].as_ref())
        .ok_or("Error: observed diff hunk is missing a repository-relative path")?
        .clone();
    Ok(Hunk {
        path,
        ranges: [parse_range(old)?, parse_range(new)?],
        start,
        consumed: [0, 0],
    })
}

fn range_parts(range: &str) -> Option<(&str, &str)> {
    let (start, lines) = range.split_once(',').unwrap_or((range, "1"));
    let is_decimal =
        |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    (is_decimal(start) && is_decimal(lines)).then_some((start, lines))
}

fn parse_range((start, lines): (&str, &str)) -> Result<[u32; 2], String> {
    let parse = |part: &str| {
        part.trim_start_matches('0')
            .parse::<u32>()
            .or_else(|error| {
                if part.bytes().all(|byte| byte == b'0') {
                    Ok(0)
                } else {
                    Err(error)
                }
            })
            .map_err(|_| "RangeError: diff range must be an unsigned 32-bit integer".to_string())
    };
    Ok([parse(start)?, parse(lines)?])
}

fn finish_hunk<'a>(
    hunk: Hunk,
    file: &FileState,
    repository: &str,
    bytes: &'a [u8],
    end: usize,
) -> Result<(HunkOrder, ObservedHunk<'a>), String> {
    if !hunk.complete() {
        return Err(format!(
            "Error: observed diff hunk body does not match declared ranges for {}",
            hunk.path
        ));
    }
    let raw_bytes = &bytes[hunk.start..end];
    let [[old_start, old_lines], [new_start, new_lines]] = hunk.ranges;
    let range = DiffHunk {
        old: DiffRange {
            start: old_start,
            lines: old_lines,
        },
        new: DiffRange {
            start: new_start,
            lines: new_lines,
        },
    };
    let order = HunkOrder {
        path: hunk.path.encode_utf16().collect(),
        old_start,
        new_start,
    };
    let observation = ObservedHunk {
        identity: hunk_identity(repository, &hunk.path, range, &file.blobs, raw_bytes)?,
        path: hunk.path,
        range,
        old_blob: file.blobs[0].clone(),
        new_blob: file.blobs[1].clone(),
        raw_bytes,
    };
    Ok((order, observation))
}

fn hunk_identity(
    repository: &str,
    path: &str,
    range: DiffHunk,
    blobs: &[Option<String>; 2],
    raw_bytes: &[u8],
) -> Result<String, String> {
    if repository.is_empty() {
        return Err("Error: repositoryIdentity must not be empty".into());
    }
    let mut hash = Sha256::new();
    hash.update(b"SEMCTXL0");
    hash.update(1u32.to_be_bytes());
    hash_bytes(&mut hash, repository.as_bytes())?;
    hash_bytes(&mut hash, path.as_bytes())?;
    for value in [
        range.old.start,
        range.old.lines,
        range.new.start,
        range.new.lines,
    ] {
        hash.update(value.to_be_bytes());
    }
    for blob in blobs {
        hash.update([u8::from(blob.is_some())]);
        if let Some(blob) = blob {
            hash_bytes(&mut hash, blob.as_bytes())?;
        }
    }
    hash_bytes(&mut hash, raw_bytes)?;
    Ok(format!("sha256:{:x}", hash.finalize()))
}

fn hash_bytes(hash: &mut Sha256, bytes: &[u8]) -> Result<(), String> {
    let len = u32::try_from(bytes.len())
        .map_err(|_| "RangeError: length must be an unsigned 32-bit integer")?;
    hash.update(len.to_be_bytes());
    hash.update(bytes);
    Ok(())
}
