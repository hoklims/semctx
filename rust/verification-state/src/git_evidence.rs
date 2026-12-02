use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;

const MAX_CAPTURE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(PartialEq, Eq)]
struct GitEntry<'a> {
    path: &'a str,
    mode: &'a str,
    object: &'a str,
}

fn refuse(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn git(root: &Path, args: &[&str]) -> io::Result<String> {
    let git_args: Vec<_> = ["--no-optional-locks", "-c", "core.fsmonitor=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let output = semctx_git_observation::git_output(root, &git_args, MAX_CAPTURE_BYTES as usize)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(io::Error::other(format!(
            "Git verification command failed: {}",
            args[0]
        )));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

fn records(raw: &str) -> io::Result<impl Iterator<Item = &str>> {
    if !raw.is_empty() && !raw.ends_with('\0') {
        return Err(refuse("incomplete Git verification output"));
    }
    Ok(raw.split_terminator('\0'))
}

fn oid(value: &str, width: usize) -> bool {
    value.len() == width
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn entries(raw: &str, tree: bool, width: usize) -> io::Result<Vec<GitEntry<'_>>> {
    let mut entries = Vec::new();
    for record in records(raw)? {
        let (header, path) = record
            .split_once('\t')
            .ok_or_else(|| refuse("invalid Git verification entry"))?;
        let fields = header.split(' ').collect::<Vec<_>>();
        let (mode, object) = match fields.as_slice() {
            [mode, "blob", object] if tree => (*mode, *object),
            [mode, object, "0"] if !tree => (*mode, *object),
            _ => return Err(refuse("unsupported Git verification entry")),
        };
        if !matches!(mode, "100644" | "100755")
            || !oid(object, width)
            || path.contains(['\\', ':', '\u{feff}'])
            || path
                .split('/')
                .any(|part| matches!(part, "" | "." | ".." | ".git"))
        {
            return Err(refuse("unsupported tracked path, mode or object"));
        }
        entries.push(GitEntry { path, mode, object });
    }
    entries.sort_by(|left, right| left.path.encode_utf16().cmp(right.path.encode_utf16()));
    if entries.windows(2).any(|pair| pair[0].path == pair[1].path) {
        return Err(refuse("duplicate tracked path"));
    }
    Ok(entries)
}

fn frame(hash: &mut Sha256, name: &str, bytes: impl AsRef<[u8]>) {
    let bytes = bytes.as_ref();
    hash.update(format!("{name}\0{}\0", bytes.len()));
    hash.update(bytes);
}

fn framed(domain: &str) -> Sha256 {
    let mut hash = Sha256::new();
    frame(&mut hash, "domain", domain);
    hash
}

fn finish(hash: Sha256) -> String {
    format!("sha256:{:x}", hash.finalize())
}

fn verify_attrs(root: &Path, entries: &[GitEntry<'_>]) -> io::Result<()> {
    for chunk in entries.chunks(32) {
        let mut args = vec!["check-attr", "--all", "-z", "--"];
        args.extend(chunk.iter().map(|entry| entry.path));
        let raw = git(root, &args)?;
        let mut fields = records(&raw)?;
        while let Some(path) = fields.next() {
            let Some(attribute) = fields.next() else {
                return Err(refuse("incomplete Git attribute output"));
            };
            let Some(value) = fields.next() else {
                return Err(refuse("incomplete Git attribute output"));
            };
            if !chunk.iter().any(|entry| entry.path == path)
                || attribute.is_empty()
                || value.is_empty()
                || matches!(attribute, "filter" | "ident" | "working-tree-encoding")
            {
                return Err(refuse("unsupported Git attributes"));
            }
        }
    }
    Ok(())
}

fn file_mode(metadata: &Metadata, index_mode: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (metadata.permissions().mode() & 0o111 != 0) == (index_mode == "100755")
    }
    #[cfg(not(unix))]
    {
        let _ = (metadata, index_mode);
        true
    }
}

fn read_tracked_file(root: &Path, entry: &GitEntry<'_>, remaining: u64) -> io::Result<Vec<u8>> {
    let mut path = root.to_path_buf();
    let mut components = entry.path.split('/').peekable();
    while let Some(part) = components.next() {
        path.push(part);
        if components.peek().is_some() && !fs::symlink_metadata(&path)?.is_dir() {
            return Err(refuse("expected ordinary tracked parent directory"));
        }
    }
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_file() || !file_mode(&metadata, entry.mode) {
        return Err(refuse("tracked file type or mode differs from the index"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(remaining + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > remaining || bytes.contains(&b'\r') {
        return Err(refuse(
            "unsupported tracked bytes or capture limit exceeded",
        ));
    }
    Ok(bytes)
}

fn blob_hex<D: Digest>(bytes: &[u8]) -> String
where
    sha2::digest::Output<D>: std::fmt::LowerHex,
{
    let mut hash = D::new();
    hash.update(format!("blob {}\0", bytes.len()));
    hash.update(bytes);
    format!("{:x}", hash.finalize())
}

pub fn capture_clean_git_state(root: &Path) -> io::Result<Value> {
    let root = root.canonicalize()?;
    let git_root = git(&root, &["rev-parse", "--show-toplevel"])?;
    if Path::new(git_root.trim_end_matches(['\r', '\n'])).canonicalize()? != root {
        return Err(refuse("expected exact Git worktree root"));
    }

    let head_raw = git(&root, &["rev-parse", "--verify", "HEAD"])?;
    let head = head_raw.trim_end_matches(['\r', '\n']);
    if !matches!(head.len(), 40 | 64) || !oid(head, head.len()) {
        return Err(refuse("invalid Git HEAD"));
    }
    let untracked = [
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        ".",
    ];
    if !git(&root, &untracked)?.is_empty() {
        return Err(refuse("non-ignored untracked paths cannot be recorded"));
    }
    let index_args = ["ls-files", "--stage", "-z", "--", "."];
    let index_raw = git(&root, &index_args)?;
    let index = entries(&index_raw, false, head.len())?;
    let tree_raw = git(&root, &["ls-tree", "-r", "-z", "--full-tree", head])?;
    if index != entries(&tree_raw, true, head.len())? {
        return Err(refuse(
            "staged changes are outside native verification scope",
        ));
    }

    let config_args = ["config", "--null", "--name-only", "--list"];
    let config = git(&root, &config_args)?;
    verify_attrs(&root, &index)?;
    let mut amount = 0;
    let mut content = framed("semctx:verification-content-state:v1");
    let mut repository = framed("semctx:verification-repository-state:v1");
    for entry in &index {
        let bytes = read_tracked_file(&root, entry, MAX_CAPTURE_BYTES - amount)?;
        amount += bytes.len() as u64;
        let object = if head.len() == 40 {
            blob_hex::<sha1::Sha1>(&bytes)
        } else {
            blob_hex::<Sha256>(&bytes)
        };
        if object != entry.object {
            return Err(refuse("tracked content differs from the index"));
        }
        frame(&mut content, "path", entry.path);
        frame(&mut content, "mode", entry.mode);
        frame(&mut content, "kind", "file");
        frame(&mut content, "content", bytes);
        frame(&mut repository, "path", entry.path);
        frame(&mut repository, "mode", entry.mode);
        frame(&mut repository, "object", entry.object);
    }

    let tracked_diff = git(
        &root,
        &[
            "diff",
            "HEAD",
            "--relative",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--",
            ".",
        ],
    )?;
    let analyzed_diff = git(
        &root,
        &[
            "diff",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            head,
            "--",
        ],
    )?;
    verify_attrs(&root, &index)?;
    if !tracked_diff.is_empty()
        || !analyzed_diff.is_empty()
        || git(&root, &["rev-parse", "--verify", "HEAD"])? != head_raw
        || git(&root, &index_args)? != index_raw
        || git(&root, &config_args)? != config
        || !git(&root, &untracked)?.is_empty()
    {
        return Err(refuse("repository changed during Git verification capture"));
    }

    let mut source = framed("semctx:verification-analyzed-source:v1");
    frame(&mut source, "head", head);
    frame(&mut source, "diff", analyzed_diff);
    let mut working = framed("semctx:verification-working-state:v1");
    frame(&mut working, "tracked-diff", tracked_diff);
    let repository = finish(repository);
    Ok(json!({
        "headCommit": head,
        "analyzedSourceHash": finish(source),
        "workingStateHash": finish(working),
        "contentStateHash": finish(content),
        "repositoryStateHash": repository,
        "indexStateHash": repository,
        "headTreeHash": repository,
    }))
}
