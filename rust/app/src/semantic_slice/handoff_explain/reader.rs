#![forbid(unsafe_code)]

use std::path::Path;

use serde_json::Value;

const DIRECTORIES: &[&str] = &[".semctx", "working", "handoffs", "v2"];
const READ_LIMIT: u64 = 1024 * 1024;

#[cfg(unix)]
mod unix;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadRefusal {
    Missing,
    Invalid,
    UnsafePath,
    UnsupportedVersion,
}

impl ReadRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::Missing => "ARTIFACT_MISSING",
            Self::Invalid | Self::UnsafePath => "ARTIFACT_INVALID",
            Self::UnsupportedVersion => "UNSUPPORTED_VERSION",
        }
    }
}

pub fn read_stored_handoff(
    root: &Path,
    capsule_hash: &str,
    validate_record: impl FnOnce(&Value) -> bool,
) -> Result<Value, ReadRefusal> {
    let record = read_stored_handoff_address(root, capsule_hash, validate_record)?;
    if record["capsule"]["capsuleHash"] != capsule_hash {
        return Err(ReadRefusal::Invalid);
    }
    Ok(record)
}

pub(in crate::semantic_slice) fn read_stored_handoff_address(
    root: &Path,
    capsule_hash: &str,
    validate_record: impl FnOnce(&Value) -> bool,
) -> Result<Value, ReadRefusal> {
    if !root.is_absolute() {
        return Err(ReadRefusal::Invalid);
    }
    let digest = capsule_hash
        .strip_prefix("sha256:")
        .filter(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or(ReadRefusal::Invalid)?;
    let name = format!("{digest}.json");
    let bytes = read_bytes(root, &name)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ReadRefusal::Invalid)?;
    let record: Value = serde_json::from_str(text).map_err(|_| ReadRefusal::Invalid)?;
    if record
        .get("schemaVersion")
        .is_some_and(|version| version.as_f64() != Some(2.0))
    {
        return Err(ReadRefusal::UnsupportedVersion);
    }
    if record["schemaVersion"].as_f64() != Some(2.0)
        || record["kind"] != "control_handoff_record"
        || !validate_record(&record)
        || semctx_canonical::canonical_json(&record).as_deref() != Ok(text)
    {
        return Err(ReadRefusal::Invalid);
    }
    Ok(record)
}

#[cfg(unix)]
use unix::read_bytes;

#[cfg(windows)]
fn read_bytes(root: &Path, name: &str) -> Result<Vec<u8>, ReadRefusal> {
    use crate::anchored_local_read::windows::{Refusal, read_bounded};
    read_bounded(root, DIRECTORIES, name, READ_LIMIT)
        .map_err(|error| match error {
            Refusal::Reparse => ReadRefusal::UnsafePath,
            _ => ReadRefusal::Invalid,
        })?
        .ok_or(ReadRefusal::Missing)
}

#[cfg(all(test, windows))]
mod tests {
    use std::{
        fs, io,
        os::windows::fs::symlink_file,
        path::{Component, Prefix},
    };

    use semctx_mcp_root::RepositoryRootResolver;

    use crate::anchored_local_read::windows::read_bounded;

    use super::{DIRECTORIES, READ_LIMIT, ReadRefusal, read_stored_handoff_address};

    #[test]
    fn handoff_address_distinguishes_ordinary_absence_from_file_links() {
        let fixture = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let raw_root = fixture.path();
        let mut resolver = RepositoryRootResolver::new(None).unwrap();
        let root = resolver.resolve(raw_root.to_str().unwrap()).unwrap();
        assert!(
            matches!(
                root.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
            ),
            "expected ordinary worker root: raw {raw_root:?}, resolved {root:?}"
        );
        let digest = "0".repeat(64);
        let address = format!("sha256:{digest}");
        let leaf = format!("{digest}.json");
        let read = || read_stored_handoff_address(root, &address, |_| true);
        let assert_missing = |entry| {
            assert_eq!(entry, io::ErrorKind::NotFound);
            let backend = read_bounded(root, DIRECTORIES, &leaf, READ_LIMIT);
            assert!(
                matches!(backend, Ok(None)),
                "expected ordinary absence: raw {raw_root:?}, resolved {root:?}, backend {backend:?}"
            );
            assert_eq!(read(), Err(ReadRefusal::Missing));
        };
        assert_missing(
            fs::symlink_metadata(root.join(".semctx"))
                .unwrap_err()
                .kind(),
        );

        let parent = root
            .join(".semctx")
            .join("working")
            .join("handoffs")
            .join("v2");
        fs::create_dir_all(&parent).unwrap();
        let outside = root.join("version.json");
        fs::write(&outside, br#"{"schemaVersion":3}"#).unwrap();
        let name = parent.join(&leaf);
        assert_missing(fs::symlink_metadata(&name).unwrap_err().kind());
        symlink_file(&outside, &name)
            .expect("Windows preview runner must permit creating a file symbolic link");
        assert_eq!(read(), Err(ReadRefusal::UnsafePath));

        fs::remove_file(outside).unwrap();
        assert_eq!(read(), Err(ReadRefusal::UnsafePath));
        assert!(fs::symlink_metadata(name).unwrap().file_type().is_symlink());
    }
}
