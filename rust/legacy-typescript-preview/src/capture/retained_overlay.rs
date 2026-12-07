use super::{Directory, Entry, require};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};

#[cfg(all(
    feature = "v8-overlay-shadow-witness",
    any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    )
))]
use serde_json::Value;
#[cfg(all(
    feature = "v8-overlay-shadow-witness",
    any(
        all(target_os = "linux", target_arch = "aarch64"),
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    )
))]
type Failure = Box<dyn std::error::Error>;

pub(super) fn readable_dependency(path: &str) -> bool {
    [
        "/package.json",
        "/tsconfig.json",
        ".d.ts",
        ".d.mts",
        ".d.cts",
    ]
    .iter()
    .any(|suffix| path.ends_with(*suffix))
}

pub(super) struct Ledger {
    pub(super) files: BTreeMap<String, (u64, String)>,
    pub(super) dirs: BTreeSet<String>,
}

impl Ledger {
    #[cfg(all(
        feature = "v8-overlay-shadow-witness",
        any(
            all(target_os = "linux", target_arch = "aarch64"),
            all(
                target_os = "macos",
                any(target_arch = "aarch64", target_arch = "x86_64")
            )
        )
    ))]
    pub(super) fn parse(source: &str, pin: &str) -> Result<Self, Failure> {
        require(hash(source.as_bytes()) == pin, "unexpected overlay ledger")?;
        let mut value: Value = serde_json::from_str(source)?;
        Ok(Self {
            files: serde_json::from_value(value["files"].take())?,
            dirs: serde_json::from_value(value["directories"].take())?,
        })
    }

    pub(super) fn check_tree(&self, root: &Directory) -> io::Result<()> {
        let mut files = self
            .files
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let mut dirs = self
            .dirs
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        visit(
            &root.child("node_modules")?,
            "node_modules",
            &mut files,
            &mut dirs,
        )?;
        require(
            files.is_empty() && dirs.is_empty(),
            "incomplete overlay dependency tree",
        )
    }
}

fn visit(
    dir: &Directory,
    prefix: &str,
    files: &mut BTreeSet<&str>,
    dirs: &mut BTreeSet<&str>,
) -> io::Result<()> {
    require(
        dirs.remove(prefix),
        "unexpected overlay dependency directory",
    )?;
    for entry in dir.entries()? {
        let name = entry?;
        if matches!(name.as_str(), "." | "..") {
            continue;
        }
        let path = format!("{prefix}/{name}");
        match dir.entry(&name)? {
            Entry::Directory => visit(&dir.child(&name)?, &path, files, dirs)?,
            Entry::Regular if files.remove(path.as_str()) => {}
            _ => {
                return Err(io::Error::other(format!(
                    "unexpected overlay dependency member: {path}"
                )));
            }
        }
    }
    Ok(())
}

fn relative_file(dir: &Directory, path: &str) -> io::Result<File> {
    match path.split_once('/') {
        Some((parent, rest)) => relative_file(&dir.child(parent)?, rest),
        None => dir.read_file(path),
    }
}

pub(super) struct HeldFile {
    name: String,
    pub(super) file: File,
    identity: Metadata,
    pub(super) digest: String,
}

impl HeldFile {
    pub(super) fn open(root: &Directory, name: &str) -> io::Result<(Self, Vec<u8>)> {
        let file = relative_file(root, name)?;
        let identity = file.metadata()?;
        let bytes = sample(&file, &identity)?;
        let digest = hash(&bytes);
        Ok((
            Self {
                name: name.into(),
                file,
                identity,
                digest,
            },
            bytes,
        ))
    }

    pub(super) fn check(&self, root: &Directory) -> io::Result<()> {
        let named = relative_file(root, &self.name)?;
        require(
            same_snapshot(&self.identity, &self.file.metadata()?)
                && hash(&sample(&named, &self.identity)?) == self.digest,
            format!("retained overlay input changed: {}", self.name),
        )
    }
}

fn sample(file: &File, expected: &Metadata) -> io::Result<Vec<u8>> {
    require(
        expected.nlink() == 1
            && expected.len() <= 12 * 1024 * 1024
            && same_snapshot(expected, &file.metadata()?),
        "unexpected retained overlay file",
    )?;
    let mut bytes = vec![0; expected.len() as usize];
    file.read_exact_at(&mut bytes, 0)?;
    require(
        same_snapshot(expected, &file.metadata()?),
        "overlay file changed during capture",
    )?;
    Ok(bytes)
}

fn same_snapshot(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev()
        && left.ino() == right.ino()
        && left.mode() == right.mode()
        && left.nlink() == right.nlink()
        && left.len() == right.len()
        && (left.mtime(), left.mtime_nsec()) == (right.mtime(), right.mtime_nsec())
        && (left.ctime(), left.ctime_nsec()) == (right.ctime(), right.ctime_nsec())
}

pub(super) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
