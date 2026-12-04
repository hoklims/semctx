use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use rustix::fd::OwnedFd;
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, Stat, fstat, linkat, mkdirat, openat, statat, unlinkat,
};
use rustix::io::Errno;
use serde_json::Value;

use super::{SchemaShape, state_token};
use crate::anchored_local_read::{open_nofollow_directory_chain, same_node, same_snapshot};

pub(super) const MAX_RECORD_BYTES: usize = 1024 * 1024;
const PATH: [&str; 4] = [".semctx", "working", "handoffs", "v2"];
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const INVALID: &str = "HANDOFF_RECORD_INVALID";
const CHANGED: &str = "CAPTURE_STATE_CHANGED";
const FAILED: &str = "HANDOFF_PERSISTENCE_FAILED";

struct Destination<'a> {
    path: PathBuf,
    root_anchor: &'a [OwnedFd],
    directories: Vec<OwnedFd>,
}

impl<'a> Destination<'a> {
    fn open(root: &Path, root_anchor: &'a [OwnedFd]) -> Result<Self, &'static str> {
        let mut held = Self {
            path: root.to_owned(),
            root_anchor,
            directories: Vec::new(),
        };
        held.recheck()?;
        for (index, component) in PATH.into_iter().enumerate() {
            let parent = held.parent()?;
            if index != 0
                && matches!(
                    statat(parent, component, AtFlags::SYMLINK_NOFOLLOW),
                    Err(Errno::NOENT)
                )
            {
                held.recheck()?;
                mkdirat(parent, component, Mode::from_bits_truncate(0o777)).map_err(|_| INVALID)?;
            }
            let directory =
                openat(parent, component, DIRECTORY, Mode::empty()).map_err(|_| INVALID)?;
            Self::check_component(parent, component, &directory)?;
            held.directories.push(directory);
            held.path.push(component);
        }
        held.recheck()?;
        Ok(held)
    }

    fn check_component(
        parent: &OwnedFd,
        name: &str,
        directory: &OwnedFd,
    ) -> Result<(), &'static str> {
        let entry = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| INVALID)?;
        let held = fstat(directory).map_err(|_| INVALID)?;
        same_node(&entry, &held).then_some(()).ok_or(INVALID)
    }

    fn recheck(&self) -> Result<(), &'static str> {
        let current = open_nofollow_directory_chain(&self.path).map_err(|_| INVALID)?;
        if current.len() == self.root_anchor.len() + self.directories.len()
            && current
                .iter()
                .zip(self.root_anchor.iter().chain(&self.directories))
                .all(|(left, right)| {
                    fstat(left)
                        .and_then(|left| fstat(right).map(|right| same_node(&left, &right)))
                        .unwrap_or(false)
                })
        {
            Ok(())
        } else {
            Err(INVALID)
        }
    }

    fn parent(&self) -> Result<&OwnedFd, &'static str> {
        self.directories
            .last()
            .or_else(|| self.root_anchor.last())
            .ok_or(INVALID)
    }
}

#[derive(Debug)]
pub(super) enum PublishError {
    Cancelled,
    Refused(&'static str),
    AfterPublication,
}

impl From<&'static str> for PublishError {
    fn from(reason: &'static str) -> Self {
        Self::Refused(reason)
    }
}

fn entry(parent: &OwnedFd, leaf: &str) -> Result<Option<Stat>, &'static str> {
    match statat(parent, leaf, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(value) if FileType::from_raw_mode(value.st_mode) == FileType::RegularFile => {
            Ok(Some(value))
        }
        Err(Errno::NOENT) => Ok(None),
        _ => Err(INVALID),
    }
}

fn read_current(
    destination: &Destination<'_>,
    leaf: &str,
    shape: &SchemaShape,
    expected: Option<&Stat>,
    validate: &dyn Fn(&Value, &str, &str) -> bool,
) -> Result<String, &'static str> {
    destination.recheck()?;
    let parent = destination.parent()?;
    let before = entry(parent, leaf)?.ok_or(INVALID)?;
    let opened = openat(
        parent,
        leaf,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| INVALID)?;
    let file = File::from(opened);
    let initial = fstat(&file).map_err(|_| INVALID)?;
    if initial.st_nlink != 1
        || !same_snapshot(&before, &initial)
        || expected.is_some_and(|expected| !same_node(expected, &initial))
    {
        return Err(INVALID);
    }
    let mut bytes = String::new();
    (&file)
        .take(MAX_RECORD_BYTES as u64 + 1)
        .read_to_string(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(INVALID);
    }
    let record: Value = serde_json::from_str(&bytes).map_err(|_| INVALID)?;
    let addressed = record["capsule"]["capsuleHash"].as_str().ok_or(INVALID)?;
    if shape.validate(&record, "").is_err()
        || !validate(&record, &bytes, addressed)
        || semctx_canonical::canonical_json(&record).as_deref() != Ok(bytes.as_str())
    {
        return Err(INVALID);
    }
    destination.recheck()?;
    let after = fstat(&file).map_err(|_| INVALID)?;
    let named = entry(parent, leaf)?.ok_or(INVALID)?;
    if after.st_nlink != 1
        || named.st_nlink != 1
        || !same_snapshot(&initial, &after)
        || !same_snapshot(&initial, &named)
    {
        return Err(INVALID);
    }
    Ok(bytes)
}

fn check_token(root: &Path, expected: &str) -> Result<(), &'static str> {
    if state_token::observe(root).as_deref() == Some(expected) {
        Ok(())
    } else {
        Err(CHANGED)
    }
}

fn require_ignored(root: &Path, relative: &str) -> Result<(), &'static str> {
    let output = semctx_git_observation::git_object_output(
        root,
        &["check-ignore", "--no-index", "-q", "--", relative],
        1024,
    )
    .map_err(|_| INVALID)?;
    (output.status.success() && output.stderr.is_empty() && output.stdout.is_empty())
        .then_some(())
        .ok_or(INVALID)
}

pub(super) fn publish(
    root: &Path,
    root_anchor: &[OwnedFd],
    bytes: &str,
    capsule_hash: &str,
    expected_token: &str,
    shape: &SchemaShape,
    cancellation: Option<&semctx_mcp_stdio::Cancellation>,
) -> Result<(), PublishError> {
    let validate = |record: &Value, _bytes: &str, hash: &str| super::contract::valid(record, hash);
    let check = || check_token(root, expected_token);
    publish_checked(
        root,
        root_anchor,
        bytes,
        capsule_hash,
        shape,
        Validation {
            record: &validate,
            token: &check,
            cancellation,
        },
    )
}

pub(super) struct Validation<'a> {
    pub(super) record: &'a dyn Fn(&Value, &str, &str) -> bool,
    pub(super) token: &'a dyn Fn() -> Result<(), &'static str>,
    pub(super) cancellation: Option<&'a semctx_mcp_stdio::Cancellation>,
}

pub(super) fn publish_checked(
    root: &Path,
    root_anchor: &[OwnedFd],
    bytes: &str,
    capsule_hash: &str,
    shape: &SchemaShape,
    validation: Validation<'_>,
) -> Result<(), PublishError> {
    let digest = capsule_hash.strip_prefix("sha256:").ok_or(INVALID)?;
    if !super::super::handoff_explain::valid_hash(capsule_hash) || bytes.len() > MAX_RECORD_BYTES {
        return Err(INVALID.into());
    }
    let record: Value = serde_json::from_str(bytes).map_err(|_| INVALID)?;
    if shape.validate(&record, "").is_err()
        || !(validation.record)(&record, bytes, capsule_hash)
        || semctx_canonical::canonical_json(&record).as_deref() != Ok(bytes)
    {
        return Err(INVALID.into());
    }
    let leaf = format!("{digest}.json");
    let nonce = getrandom::u64().map_err(|_| FAILED)?;
    let stage = format!("{leaf}.{nonce:016x}.tmp");
    let directory = PATH.join("/");
    require_ignored(root, &format!("{directory}/{leaf}"))?;
    require_ignored(root, &format!("{directory}/{stage}"))?;
    if validation
        .cancellation
        .is_some_and(semctx_mcp_stdio::Cancellation::is_cancelled)
    {
        return Err(PublishError::Cancelled);
    }
    let destination = Destination::open(root, root_anchor)?;
    let parent = destination.parent()?;
    if entry(parent, &leaf)?.is_some() {
        let require_bytes = || {
            (read_current(&destination, &leaf, shape, None, validation.record)? == bytes)
                .then_some(())
                .ok_or("HANDOFF_HASH_MISMATCH")
        };
        require_bytes()?;
        (validation.token)()?;
        return require_bytes().map_err(PublishError::from);
    }

    let file = openat(
        parent,
        stage.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .map_err(|_| FAILED)?;
    let mut file = File::from(file);
    let initial = fstat(&file).map_err(|_| FAILED)?;
    let linked = (|| {
        file.write_all(bytes.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|_| FAILED)?;
        let staged = fstat(&file).map_err(|_| FAILED)?;
        (validation.token)()?;
        destination.recheck()?;
        if entry(parent, &leaf)?.is_some() {
            return Err(INVALID.into());
        }
        let held = fstat(&file).map_err(|_| FAILED)?;
        let named = entry(parent, &stage)?.ok_or(FAILED)?;
        if staged.st_nlink != 1
            || held.st_nlink != 1
            || named.st_nlink != 1
            || !same_snapshot(&staged, &held)
            || !same_snapshot(&staged, &named)
        {
            return Err(FAILED.into());
        }
        let link = || {
            linkat(
                parent,
                stage.as_str(),
                parent,
                leaf.as_str(),
                AtFlags::empty(),
            )
        };
        match validation.cancellation {
            Some(cancellation) => cancellation
                .publish_if_active(link)
                .ok_or(PublishError::Cancelled)?,
            None => link(),
        }
        .map_err(|_| FAILED)?;
        Ok(staged)
    })();
    let cleanup = || -> Result<(), &'static str> {
        if entry(parent, &stage)?.is_some_and(|current| same_node(&initial, &current)) {
            unlinkat(parent, stage.as_str(), AtFlags::empty()).map_err(|_| FAILED)?;
        }
        Ok(())
    };
    match linked {
        Err(reason) => {
            let _ = cleanup();
            Err(reason)
        }
        Ok(staged) => finish_link(cleanup, || {
            (read_current(&destination, &leaf, shape, Some(&staged), validation.record)? == bytes)
                .then_some(())
                .ok_or(INVALID)
        }),
    }
}

fn finish_link(
    cleanup: impl FnOnce() -> Result<(), &'static str>,
    verify: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), PublishError> {
    let _ = cleanup();
    verify().map_err(|_| PublishError::AfterPublication)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn refuses_replaced_root_before_creating_any_handoff_directory() {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        let root = base.join("root");
        let previous = base.join("previous");
        fs::create_dir_all(root.join(".semctx")).unwrap();
        let anchor = open_nofollow_directory_chain(&root).unwrap();
        fs::rename(&root, &previous).unwrap();
        fs::create_dir_all(root.join(".semctx")).unwrap();
        assert!(matches!(Destination::open(&root, &anchor), Err(INVALID)));
        assert!(!root.join(".semctx/working").exists());
        assert!(!previous.join(".semctx/working").exists());
    }

    fn verify_link(path: &Path, held: &File, expected: &[u8]) -> Result<(), &'static str> {
        let held = fstat(held).map_err(|_| INVALID)?;
        let named = rustix::fs::lstat(path).map_err(|_| INVALID)?;
        (held.st_nlink == 1
            && same_snapshot(&held, &named)
            && fs::read(path)
                .as_deref()
                .is_ok_and(|bytes| bytes == expected))
        .then_some(())
        .ok_or(INVALID)
    }

    #[test]
    fn one_link_after_stage_replacement_is_a_valid_publication() {
        let temporary = tempfile::tempdir().unwrap();
        let stage = temporary.path().join("stage");
        let record = temporary.path().join("record");
        fs::write(&stage, b"record").unwrap();
        let held = File::open(&stage).unwrap();
        fs::hard_link(&stage, &record).unwrap();
        fs::remove_file(&stage).unwrap();
        fs::create_dir(&stage).unwrap();
        let result = finish_link(
            || fs::remove_file(&stage).map_err(|_| FAILED),
            || verify_link(&record, &held, b"record"),
        );
        assert!(result.is_ok());
        assert_eq!(fs::read(&record).unwrap(), b"record");
        assert!(stage.is_dir());
    }

    #[test]
    fn failed_cleanup_with_owned_stage_link_has_indeterminate_effect() {
        let temporary = tempfile::tempdir().unwrap();
        let stage = temporary.path().join("stage");
        let record = temporary.path().join("record");
        fs::write(&stage, b"record").unwrap();
        let held = File::open(&stage).unwrap();
        fs::hard_link(&stage, &record).unwrap();
        let result = finish_link(
            || fs::remove_dir(&stage).map_err(|_| FAILED),
            || verify_link(&record, &held, b"record"),
        );
        assert!(matches!(result, Err(PublishError::AfterPublication)));
        assert_eq!(fstat(&held).unwrap().st_nlink, 2);
        assert_eq!(fs::read(&record).unwrap(), b"record");
        assert_eq!(fs::read(&stage).unwrap(), b"record");
    }

    #[test]
    fn post_link_readback_failure_has_indeterminate_effect() {
        let temporary = tempfile::tempdir().unwrap();
        let stage = temporary.path().join("stage");
        let record = temporary.path().join("record");
        fs::write(&stage, b"record").unwrap();
        let held = File::open(&stage).unwrap();
        fs::hard_link(&stage, &record).unwrap();
        fs::write(&record, b"changed").unwrap();
        let result = finish_link(
            || fs::remove_file(&stage).map_err(|_| FAILED),
            || verify_link(&record, &held, b"record"),
        );
        assert!(matches!(result, Err(PublishError::AfterPublication)));
        assert_eq!(fs::read(&record).unwrap(), b"changed");
        assert!(!stage.exists());
    }
}

#[cfg(all(test, unix))]
mod recapture_tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn rejects_live_change_after_staging_before_linking() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        assert!(
            Command::new("git")
                .args(["init", "--template=", "-q"])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        fs::create_dir(root.join(".semctx")).unwrap();
        fs::write(root.join(".gitignore"), "/.semctx/\n").unwrap();
        let source = root.join("value.sql");
        fs::write(&source, "CREATE TABLE account (id integer);\n").unwrap();
        let expected = fs::read(&source).unwrap();
        let anchor = open_nofollow_directory_chain(&root).unwrap();
        let shape = SchemaShape::from_schema(serde_json::json!({
            "type":"object","properties":{
                "capsule":{"type":"object","properties":{"capsuleHash":{"type":"string"}}}
            },"required":["capsule"]
        }))
        .unwrap();
        let hash = format!("sha256:{}", "a".repeat(64));
        let record = format!("{{\"capsule\":{{\"capsuleHash\":\"{hash}\"}}}}");
        let directory = root.join(".semctx/working/handoffs/v2");
        let check = || {
            let entries = fs::read_dir(&directory)
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(entries.len(), 1);
            let staged = entries[0].path();
            assert_eq!(staged.extension().unwrap(), "tmp");
            assert_eq!(fs::read_to_string(staged).unwrap(), record);
            fs::write(&source, "CREATE TABLE account (id integer, label text);\n").unwrap();
            (fs::read(&source).unwrap() == expected)
                .then_some(())
                .ok_or(CHANGED)
        };
        let observed = publish_checked(
            &root,
            &anchor,
            &record,
            &hash,
            &shape,
            Validation {
                record: &|_, _, _| true,
                token: &check,
                cancellation: None,
            },
        );
        match observed {
            Err(PublishError::Refused(CHANGED)) => {}
            Err(PublishError::Refused(reason)) => panic!("unexpected refusal: {reason}"),
            Err(PublishError::AfterPublication) => panic!("unexpected incomplete publication"),
            Err(PublishError::Cancelled) => panic!("unexpected cancellation"),
            Ok(()) => panic!("published despite distinct state"),
        }
        assert_eq!(fs::read_dir(directory).unwrap().count(), 0);
    }
}
