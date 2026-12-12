use std::collections::BTreeSet;

use crate::{DiffFile, DiffHunk, DiffRange};

mod paths;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DiffStatus {
    Added,
    Deleted,
    Modified,
    Renamed,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum UnscopedReason {
    Binary,
    ModeOnly,
    EmptyAdded,
    EmptyDeleted,
    RenameOnly,
    Unrecognized,
}

#[derive(Debug, PartialEq, Eq)]
pub struct UnscopedDiffBlock {
    pub paths: Vec<String>,
    pub reason: UnscopedReason,
}

#[derive(Debug, PartialEq, Eq, Default)]
pub struct ParsedDiffChanges {
    pub scope_paths: Vec<String>,
    pub files: Vec<DiffFile>,
    pub unscoped: Vec<UnscopedDiffBlock>,
}

struct Block {
    paths: Vec<String>,
    reason: UnscopedReason,
    has_content: bool,
}

#[derive(Default)]
struct Parser {
    result: ParsedDiffChanges,
    paths: BTreeSet<String>,
    block: Option<Block>,
    old: Option<Option<String>>,
    rename: Option<String>,
    copy: Option<String>,
    current: Option<usize>,
    active: Option<(DiffHunk, [u32; 2])>,
}

pub fn parse_unified_diff_changes(bytes: &[u8]) -> Result<ParsedDiffChanges, String> {
    let mut parser = Parser::default();
    for raw in bytes.split_inclusive(|byte| *byte == b'\n') {
        let line = raw.strip_suffix(b"\n").unwrap_or(raw);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if parser.consume(line)? {
            continue;
        }
        let line = std::str::from_utf8(line).map_err(|_| "invalid UTF-8 diff metadata")?;
        parser.line(line)?;
    }
    parser.finish_hunk()?;
    parser.finish_block()?;
    parser.result.scope_paths = parser.paths.into_iter().collect();
    parser
        .result
        .scope_paths
        .sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    Ok(parser.result)
}

impl Parser {
    fn consume(&mut self, line: &[u8]) -> Result<bool, String> {
        let Some((hunk, consumed)) = self.active.as_mut() else {
            return Ok(false);
        };
        if line == b"\\ No newline at end of file" {
            return Ok(true);
        }
        if *consumed == [hunk.old.lines, hunk.new.lines] {
            self.active = None;
            return Ok(false);
        }
        match line.first() {
            Some(b' ') => {
                consumed[0] += 1;
                consumed[1] += 1;
            }
            Some(b'-') => consumed[0] += 1,
            Some(b'+') => consumed[1] += 1,
            _ => return Err("incomplete unified diff hunk".into()),
        }
        if consumed[0] > hunk.old.lines || consumed[1] > hunk.new.lines {
            return Err("unified diff hunk exceeds its declared ranges".into());
        }
        Ok(true)
    }

    fn finish_hunk(&self) -> Result<(), String> {
        if self
            .active
            .is_some_and(|(hunk, consumed)| consumed != [hunk.old.lines, hunk.new.lines])
        {
            return Err("incomplete unified diff hunk".into());
        }
        Ok(())
    }

    fn finish_block(&mut self) -> Result<(), String> {
        self.finish_file()?;
        if self.old.is_some() {
            return Err("invalid or unpaired unified diff file header".into());
        }
        if self.rename.is_some() {
            return Err("invalid or unpaired unified diff rename metadata".into());
        }
        if self.copy.is_some() {
            return Err("invalid or unpaired unified diff copy metadata".into());
        }
        if let Some(block) = self.block.take()
            && !block.has_content
        {
            self.paths.extend(block.paths.iter().cloned());
            self.result.unscoped.push(UnscopedDiffBlock {
                paths: block.paths,
                reason: block.reason,
            });
        }
        self.current = None;
        Ok(())
    }

    fn finish_file(&self) -> Result<(), String> {
        if self
            .current
            .is_some_and(|index| self.result.files[index].hunks.is_empty())
        {
            return Err("unified diff file has no hunk".into());
        }
        Ok(())
    }

    fn line(&mut self, line: &str) -> Result<(), String> {
        if let Some(old) = self.old.take() {
            let raw = line
                .strip_prefix("+++ ")
                .ok_or("invalid or unpaired unified diff file header")?;
            return self.file(old, paths::header(raw, "b/")?);
        }
        if let Some(header) = line.strip_prefix("diff --git ") {
            self.finish_block()?;
            self.block = Some(Block {
                paths: paths::explicit_header(header),
                reason: UnscopedReason::Unrecognized,
                has_content: false,
            });
        } else if let Some(raw) = line.strip_prefix("--- ") {
            self.finish_file()?;
            self.old = Some(paths::header(raw, "a/")?);
            self.current = None;
        } else if line.starts_with("+++ ") {
            return Err("invalid or unpaired unified diff file header".into());
        } else if let Some(raw) = line.strip_prefix("rename from ") {
            if self.block.is_none() || self.rename.is_some() {
                return Err("invalid or unpaired unified diff rename metadata".into());
            }
            self.rename = Some(paths::normalize(&paths::decode(raw)?)?);
        } else if let Some(raw) = line.strip_prefix("rename to ") {
            let from = self
                .rename
                .take()
                .ok_or("invalid or unpaired unified diff rename metadata")?;
            let to = paths::normalize(&paths::decode(raw)?)?;
            let block = self
                .block
                .as_mut()
                .ok_or("invalid or unpaired unified diff rename metadata")?;
            block.paths = vec![from, to];
            block.reason = UnscopedReason::RenameOnly;
            self.paths.extend(block.paths.iter().cloned());
        } else if let Some(raw) = line.strip_prefix("copy from ") {
            if self.block.is_none() || self.copy.is_some() {
                return Err("invalid or unpaired unified diff copy metadata".into());
            }
            self.copy = Some(paths::normalize(&paths::decode(raw)?)?);
        } else if let Some(raw) = line.strip_prefix("copy to ") {
            let from = self
                .copy
                .take()
                .ok_or("invalid or unpaired unified diff copy metadata")?;
            let to = paths::normalize(&paths::decode(raw)?)?;
            let block = self
                .block
                .as_mut()
                .ok_or("invalid or unpaired unified diff copy metadata")?;
            block.paths = vec![from, to];
            self.paths.extend(block.paths.iter().cloned());
        } else if line.starts_with("@@") {
            self.hunk(line)?;
        } else {
            self.metadata(line)?;
        }
        Ok(())
    }

    fn file(&mut self, old: Option<String>, new: Option<String>) -> Result<(), String> {
        let path = new
            .as_ref()
            .or(old.as_ref())
            .ok_or("unified diff has no canonical paths")?
            .clone();
        self.paths.extend(old.iter().chain(new.iter()).cloned());
        let status = match (&old, &new) {
            (None, _) => DiffStatus::Added,
            (_, None) => DiffStatus::Deleted,
            (Some(old), Some(new)) if old != new => DiffStatus::Renamed,
            _ => DiffStatus::Modified,
        };
        if let Some(block) = &mut self.block {
            block.has_content = true;
        }
        self.current = Some(self.result.files.len());
        self.result.files.push(DiffFile {
            path,
            hunks: Vec::new(),
            whole_file: old.is_none() || new.is_none(),
            old_path: (status == DiffStatus::Renamed).then_some(old).flatten(),
            status,
        });
        Ok(())
    }

    fn hunk(&mut self, line: &str) -> Result<(), String> {
        let (old, rest) = line
            .strip_prefix("@@ -")
            .and_then(|line| line.split_once(" +"))
            .ok_or("invalid unified diff hunk header")?;
        let (new, _) = rest
            .split_once(" @@")
            .ok_or("invalid unified diff hunk header")?;
        let range = |raw| -> Result<DiffRange, String> {
            let [start, lines] =
                crate::parse_range(crate::range_parts(raw).ok_or("invalid unified diff range")?)?;
            Ok(DiffRange { start, lines })
        };
        let hunk = DiffHunk {
            old: range(old)?,
            new: range(new)?,
        };
        let index = self.current.ok_or("unified diff hunk has no file header")?;
        self.result.files[index].hunks.push(hunk);
        self.active = Some((hunk, [0, 0]));
        Ok(())
    }

    fn metadata(&mut self, line: &str) -> Result<(), String> {
        if line.is_empty() {
            return Ok(());
        }
        let block = self
            .block
            .as_mut()
            .ok_or("unrecognized unified diff content")?;
        if block.has_content {
            return Err("unrecognized unified diff content".into());
        }
        if line.starts_with("Binary files ") || line == "GIT binary patch" {
            block.reason = UnscopedReason::Binary;
        } else if line.starts_with("new file mode ") {
            block.reason = UnscopedReason::EmptyAdded;
        } else if line.starts_with("deleted file mode ") {
            block.reason = UnscopedReason::EmptyDeleted;
        } else if line.starts_with("old mode ") || line.starts_with("new mode ") {
            block.reason = UnscopedReason::ModeOnly;
        }
        Ok(())
    }
}
