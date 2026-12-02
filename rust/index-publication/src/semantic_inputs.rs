use crate::SealError;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::Path;

const MAX_FILE_BYTES: u64 = 64 * 1024;
const SCAFFOLD_FILES: &[&str] = &[
    "assumptions.sem",
    "changes",
    "decisions.sem",
    "evidence.sem",
    "goals.sem",
    "invariants.sem",
    "unknowns.sem",
];

#[derive(PartialEq, Eq)]
enum EmptySemanticInputs {
    Absent,
    Scaffold(Vec<Vec<u8>>),
}

pub(crate) fn require_empty_semantic_inputs(workspace: &Path) -> Result<(), SealError> {
    let capture = capture_empty_inputs(workspace)?;
    if capture != capture_empty_inputs(workspace)? {
        return Err(SealError::UnsupportedEvidence);
    }
    Ok(())
}

fn capture_empty_inputs(workspace: &Path) -> Result<EmptySemanticInputs, SealError> {
    require_directory(workspace)?;
    let semantic = workspace.join("semantic");
    let working = workspace.join("working");
    if absent(&semantic)? && absent(&working)? {
        return Ok(EmptySemanticInputs::Absent);
    }

    require_empty_directory(&working)?;
    require_directory(&semantic)?;
    let directory = fs::read_dir(&semantic).map_err(unsupported)?;
    let mut names = directory
        .take(SCAFFOLD_FILES.len() + 1)
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(unsupported)?;
    names.sort();
    if !names.iter().eq(SCAFFOLD_FILES.iter().copied()) {
        return Err(SealError::UnsupportedEvidence);
    }
    require_empty_directory(&semantic.join("changes"))?;
    let bytes = SCAFFOLD_FILES
        .iter()
        .filter(|name| **name != "changes")
        .map(|name| read_comments(&semantic.join(name)))
        .collect::<Result<_, _>>()?;
    Ok(EmptySemanticInputs::Scaffold(bytes))
}

fn read_comments(path: &Path) -> Result<Vec<u8>, SealError> {
    let allowed = |metadata: &Metadata| {
        ordinary(metadata) && metadata.is_file() && metadata.len() <= MAX_FILE_BYTES
    };
    let before = fs::symlink_metadata(path).map_err(unsupported)?;
    if !allowed(&before) {
        return Err(SealError::UnsupportedEvidence);
    }
    let file = File::open(path).map_err(unsupported)?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(unsupported)?;
    let after = fs::symlink_metadata(path).map_err(unsupported)?;
    let text = std::str::from_utf8(&bytes).map_err(unsupported)?;
    if !allowed(&after)
        || bytes.len() as u64 != before.len()
        || bytes.len() as u64 != after.len()
        || !text.split('\n').all(|line| {
            let line = line.trim_matches(|character: char| {
                character == '\u{feff}' || character.is_whitespace() && character != '\u{0085}'
            });
            line.is_empty() || line.starts_with('#')
        })
    {
        return Err(SealError::UnsupportedEvidence);
    }
    Ok(bytes)
}

fn absent(path: &Path) -> Result<bool, SealError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) => Err(unsupported(error)),
    }
}

fn require_directory(path: &Path) -> Result<(), SealError> {
    let metadata = fs::symlink_metadata(path).map_err(unsupported)?;
    if ordinary(&metadata) && metadata.is_dir() {
        Ok(())
    } else {
        Err(SealError::UnsupportedEvidence)
    }
}

fn require_empty_directory(path: &Path) -> Result<(), SealError> {
    require_directory(path)?;
    if fs::read_dir(path).map_err(unsupported)?.next().is_none() {
        Ok(())
    } else {
        Err(SealError::UnsupportedEvidence)
    }
}

#[cfg(windows)]
fn ordinary(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

#[cfg(not(windows))]
fn ordinary(metadata: &Metadata) -> bool {
    !metadata.file_type().is_symlink()
}

fn unsupported<T>(_: T) -> SealError {
    SealError::UnsupportedEvidence
}
