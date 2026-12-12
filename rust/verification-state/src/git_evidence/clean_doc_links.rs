use super::{
    ExpectedWorktree, GitEntry, MAX_CAPTURE_BYTES, capture_tracked_state_with_links,
    entries_with_links, exact_worktree_root, git, read_tracked_file, refuse,
};
use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, Stat, fstat, openat, readlinkat, statat};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

const MAX_LINKS: usize = 8;
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

struct DocLink {
    object: String,
    target: String,
    link: Stat,
    referent: Stat,
}

pub struct CleanDocLinks {
    state: Value,
    root_name: PathBuf,
    root: OwnedFd,
    docs: OwnedFd,
    links: BTreeMap<String, DocLink>,
}

fn ordinary_name(name: &str) -> bool {
    !matches!(name, "" | "." | ".." | ".git")
        && name.len() <= 255
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn doc_name(path: &str) -> Option<&str> {
    let name = path.strip_prefix("docs/")?;
    let stem = name.strip_suffix(".md")?;
    ordinary_name(stem).then_some(name)
}

fn same_inode(left: &Stat, right: &Stat) -> bool {
    left.st_dev == right.st_dev && left.st_ino == right.st_ino && left.st_mode == right.st_mode
}

fn read_doc_link(root: &OwnedFd, docs: &OwnedFd, name: &str) -> io::Result<(String, Stat, Stat)> {
    let link = statat(docs, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(link.st_mode) != FileType::Symlink || link.st_size > 258 {
        return Err(refuse("expected a bounded ordinary docs link"));
    }
    let bytes = readlinkat(docs, name, Vec::new())?;
    let target = bytes
        .to_str()
        .ok()
        .and_then(|bytes| bytes.strip_prefix("../"))
        .filter(|name| ordinary_name(name))
        .ok_or_else(|| refuse("expected a direct link to a repository-root filename"))?;
    let referent = statat(root, target, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(referent.st_mode) != FileType::RegularFile
        || !same_inode(&link, &statat(docs, name, AtFlags::SYMLINK_NOFOLLOW)?)
    {
        return Err(refuse("docs link or its ordinary target changed"));
    }
    Ok((target.to_owned(), link, referent))
}

impl CleanDocLinks {
    pub fn git_state(&self) -> &Value {
        &self.state
    }

    pub fn paths_and_objects(&self) -> impl Iterator<Item = (&str, &str)> {
        self.links
            .iter()
            .map(|(path, link)| (path.as_str(), link.object.as_str()))
    }

    pub fn revalidate_names(&self) -> io::Result<()> {
        if !same_inode(
            &fstat(&self.root)?,
            &statat(CWD, &self.root_name, AtFlags::SYMLINK_NOFOLLOW)?,
        ) || !same_inode(
            &fstat(&self.docs)?,
            &statat(&self.root, "docs", AtFlags::SYMLINK_NOFOLLOW)?,
        ) {
            return Err(refuse("docs link directory changed"));
        }
        for (path, prior) in &self.links {
            let name =
                doc_name(path).ok_or_else(|| refuse("unexpected retained docs link path"))?;
            let (target, link, referent) = read_doc_link(&self.root, &self.docs, name)?;
            if target != prior.target
                || !same_inode(&link, &prior.link)
                || !same_inode(&referent, &prior.referent)
            {
                return Err(refuse("retained docs link or target changed"));
            }
        }
        Ok(())
    }
}

pub fn capture_clean_doc_links(root: &Path) -> io::Result<CleanDocLinks> {
    let root_name = exact_worktree_root(root)?;
    let root = openat(CWD, &root_name, DIR_FLAGS, Mode::empty())?;
    let docs = openat(&root, "docs", DIR_FLAGS, Mode::empty())?;
    let head = git(&root_name, &["rev-parse", "--verify", "HEAD"])?;
    let head = head.trim_end_matches(['\r', '\n']);
    let raw = git(&root_name, &["ls-files", "--stage", "-z", "--", "."])?;
    let entries = entries_with_links(&raw, false, head.len(), |entry| {
        doc_name(entry.path).is_some()
    })?;
    let mut links = BTreeMap::new();
    for entry in entries.iter().filter(|entry| entry.mode == "120000") {
        if links.len() == MAX_LINKS {
            return Err(refuse("too many retained docs links"));
        }
        let name = doc_name(entry.path).ok_or_else(|| refuse("unsupported docs link"))?;
        let (target, link, referent) = read_doc_link(&root, &docs, name)?;
        if !entries
            .iter()
            .any(|candidate| candidate.path == target && candidate.mode != "120000")
        {
            return Err(refuse("docs link target is not an ordinary tracked file"));
        }
        links.insert(
            entry.path.to_owned(),
            DocLink {
                object: entry.object.to_owned(),
                target,
                link,
                referent,
            },
        );
    }
    if links.is_empty() {
        return Err(refuse("no tracked docs links"));
    }
    let accepted = |entry: &GitEntry<'_>| {
        links
            .get(entry.path)
            .is_some_and(|link| link.object == entry.object)
    };
    let mut seen = 0;
    let (state, _) = capture_tracked_state_with_links(
        &root_name,
        ExpectedWorktree::Clean,
        "",
        MAX_CAPTURE_BYTES,
        None,
        |root, entry, remaining| {
            if entry.mode != "120000" {
                return read_tracked_file(root, entry, remaining);
            }
            let link = links
                .get(entry.path)
                .ok_or_else(|| refuse("missing retained docs link"))?;
            let bytes = format!("../{}", link.target).into_bytes();
            if bytes.len() as u64 > remaining {
                return Err(refuse("tracked link exceeded its capture limit"));
            }
            seen += 1;
            Ok(bytes)
        },
        accepted,
    )?;
    if seen != links.len()
        || git(&root_name, &["ls-files", "--stage", "-z", "--", "."])? != raw
        || state["headCommit"].as_str() != Some(head)
    {
        return Err(refuse("docs link inventory changed"));
    }
    let result = CleanDocLinks {
        state,
        root_name,
        root,
        docs,
        links,
    };
    result.revalidate_names()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, process::Command};

    fn git_at(root: &Path, args: &[&str]) {
        let reply = Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(
            reply.status.success(),
            "{}",
            String::from_utf8_lossy(&reply.stderr)
        );
    }

    fn repository(target: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        git_at(root.path(), &["init", "-q"]);
        fs::create_dir(root.path().join("docs")).unwrap();
        fs::write(root.path().join("README.md"), "# Test\n").unwrap();
        symlink(target, root.path().join("docs/index.md")).unwrap();
        git_at(root.path(), &["add", "--", "README.md", "docs/index.md"]);
        git_at(
            root.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "fixture",
            ],
        );
        root
    }

    #[test]
    fn retained_docs_directory_rename_with_identical_link_refuses() {
        let fixture = repository("../README.md");
        let root = fixture.path().canonicalize().unwrap();
        let observed = capture_clean_doc_links(&root).unwrap();
        assert_eq!(observed.paths_and_objects().count(), 1);
        assert!(super::super::capture_clean_git_state(&root).is_err());
        let elsewhere = tempfile::tempdir_in(root.parent().unwrap()).unwrap();
        fs::rename(root.join("docs"), elsewhere.path().join("docs")).unwrap();
        fs::create_dir(root.join("docs")).unwrap();
        symlink("../README.md", root.join("docs/index.md")).unwrap();
        let replacement = capture_clean_doc_links(&root).unwrap();
        assert_eq!(observed.git_state(), replacement.git_state());
        assert!(observed.revalidate_names().is_err());
    }

    #[test]
    fn disallowed_links_and_same_payload_stubs_refuse() {
        for target in [
            "../somewhere",
            "../../README.md",
            "../docs/../README.md",
            "/README.md",
        ] {
            let fixture = repository(target);
            assert!(capture_clean_doc_links(&fixture.path().canonicalize().unwrap()).is_err());
        }
        let fixture = repository("../README.md");
        let root = fixture.path().canonicalize().unwrap();
        fs::remove_file(root.join("docs/index.md")).unwrap();
        fs::write(root.join("docs/index.md"), "../README.md").unwrap();
        assert!(capture_clean_doc_links(&root).is_err());
    }

    #[test]
    fn selected_python_links_refuse() {
        let fixture = repository("../README.md");
        let root = fixture.path().canonicalize().unwrap();
        fs::rename(root.join("docs/index.md"), root.join("docs/index.py")).unwrap();
        git_at(&root, &["add", "--", "docs"]);
        git_at(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "selected",
            ],
        );
        assert!(capture_clean_doc_links(&root).is_err());
    }
}
