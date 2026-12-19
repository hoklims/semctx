use super::{BlobContent, MAX_CAPTURE_BYTES, blob_id, finish, frame, framed, refuse};
use semctx_git_observation::{DEFAULT_GIT_TIMEOUT, git_object_output_with_stdin, git_output};
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, Metadata};
use std::io;
use std::path::Path;
use std::process::Output;

const ATTRIBUTES: [&str; 3] = ["filter", "ident", "working-tree-encoding"];

struct IndexEntry {
    mode: String,
    object: String,
    skip_worktree: bool,
}

#[derive(PartialEq, Eq)]
struct Attributes {
    values: BTreeMap<String, String>,
    explicit_transformer: bool,
    conversion: BTreeMap<String, String>,
}

impl Attributes {
    fn identity_conversion(&self) -> bool {
        !self.explicit_transformer && self.values.values().all(|value| value == "unspecified")
    }
}

fn output(root: &Path, args: &[&str]) -> io::Result<Output> {
    let args: Vec<_> = [
        "-c",
        "core.fsmonitor=false",
        "-c",
        "diff.autoRefreshIndex=false",
    ]
    .into_iter()
    .chain(args.iter().copied())
    .collect();
    git_output(root, &args, MAX_CAPTURE_BYTES as usize)
}

fn bytes(root: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    let output = output(root, args)?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "Git verification command failed: {}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(output.stdout)
}

fn text(root: &Path, args: &[&str]) -> io::Result<String> {
    Ok(decode(&bytes(root, args)?))
}

fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned()
}

fn records(raw: &str) -> io::Result<impl Iterator<Item = &str>> {
    if !raw.is_empty() && !raw.ends_with('\0') {
        return Err(refuse("incomplete Git verification output"));
    }
    Ok(raw.split_terminator('\0'))
}

fn normalize(path: &str) -> String {
    path.replace('\\', "/")
}

fn sorted(mut paths: Vec<String>) -> Vec<String> {
    paths.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    paths.dedup();
    paths
}

fn object_id(value: &str) -> bool {
    (40..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn tracked_entries(root: &Path) -> io::Result<BTreeMap<String, IndexEntry>> {
    let skip = text(root, &["ls-files", "-v", "-z", "--", "."])?;
    let skip = records(&skip)?
        .filter_map(|record| record.strip_prefix("S ").map(normalize))
        .collect::<BTreeSet<_>>();
    let raw = text(root, &["ls-files", "--stage", "-z", "--", "."])?;
    let mut entries = BTreeMap::new();
    for record in records(&raw)? {
        let (header, path) = record
            .split_once('\t')
            .ok_or_else(|| refuse("invalid Git index entry"))?;
        let fields = header.split(' ').collect::<Vec<_>>();
        let [mode, object, stage] = fields.as_slice() else {
            return Err(refuse("invalid Git index entry"));
        };
        if mode.len() != 6
            || !mode.bytes().all(|byte| byte.is_ascii_digit())
            || !object_id(object)
            || path.is_empty()
            || *stage != "0"
        {
            return Err(refuse("invalid or unmerged Git index entry"));
        }
        let path = normalize(path);
        let skip_worktree = skip.contains(&path);
        entries.insert(
            path,
            IndexEntry {
                mode: (*mode).to_owned(),
                object: (*object).to_owned(),
                skip_worktree,
            },
        );
    }
    Ok(entries)
}

fn check_attr_stdin_text(root: &Path, args: &[&str], request: Vec<u8>) -> io::Result<String> {
    let git_args: Vec<_> = [
        "-c",
        "core.fsmonitor=false",
        "-c",
        "diff.autoRefreshIndex=false",
    ]
    .into_iter()
    .chain(args.iter().copied())
    .collect();
    let output = git_object_output_with_stdin(
        root,
        &git_args,
        request,
        DEFAULT_GIT_TIMEOUT,
        MAX_CAPTURE_BYTES as usize,
    )?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "Git verification command failed: check-attr: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(decode(&output.stdout))
}

fn attributes(root: &Path, paths: &[String]) -> io::Result<BTreeMap<String, Attributes>> {
    let mut result = BTreeMap::new();
    for chunk in paths.chunks(65_536) {
        let mut request = Vec::new();
        let mut requested = BTreeSet::new();
        for path in chunk {
            requested.insert(path.as_str());
            request.extend_from_slice(path.as_bytes());
            request.push(0);
        }
        let small = chunk.len() <= 32 && request.len() <= 4096;
        let raw = if small {
            let mut args = vec!["check-attr", "-z"];
            args.extend(ATTRIBUTES);
            args.push("--");
            args.extend(chunk.iter().map(String::as_str));
            text(root, &args)?
        } else {
            let mut args = vec!["check-attr", "-z", "--stdin"];
            args.extend(ATTRIBUTES);
            check_attr_stdin_text(root, &args, request.clone())?
        };
        let fields = records(&raw)?.collect::<Vec<_>>();
        if fields.len() % 3 != 0 {
            return Err(refuse("invalid Git attribute output"));
        }
        let mut values = BTreeMap::new();
        for triple in fields.chunks_exact(3) {
            let [path, name, value] = [triple[0], triple[1], triple[2]];
            if !requested.contains(path)
                || !ATTRIBUTES.contains(&name)
                || value.is_empty()
                || values.insert((path, name), value).is_some()
            {
                return Err(refuse("invalid Git attribute output"));
            }
        }
        let raw_all = if small {
            let mut args = vec!["check-attr", "-z", "--all", "--"];
            args.extend(chunk.iter().map(String::as_str));
            text(root, &args)?
        } else {
            check_attr_stdin_text(root, &["check-attr", "-z", "--all", "--stdin"], request)?
        };
        let all = records(&raw_all)?.collect::<Vec<_>>();
        if all.len() % 3 != 0 {
            return Err(refuse("invalid Git all-attribute output"));
        }
        let mut all_values = BTreeMap::new();
        for triple in all.chunks_exact(3) {
            let [path, name, value] = [triple[0], triple[1], triple[2]];
            if !requested.contains(path)
                || name.is_empty()
                || value.is_empty()
                || all_values.insert((path, name), value).is_some()
                || ATTRIBUTES.contains(&name) && values.get(&(path, name)) != Some(&value)
            {
                return Err(refuse("Git attributes changed during capture"));
            }
        }
        for path in chunk {
            let mut selected = BTreeMap::new();
            for name in ATTRIBUTES {
                selected.insert(
                    name.to_owned(),
                    values
                        .get(&(path.as_str(), name))
                        .ok_or_else(|| refuse("incomplete Git attribute output"))?
                        .to_string(),
                );
            }
            result.insert(
                path.clone(),
                Attributes {
                    values: selected,
                    explicit_transformer: ATTRIBUTES
                        .iter()
                        .any(|name| all_values.contains_key(&(path.as_str(), *name))),
                    conversion: ["text", "eol"]
                        .into_iter()
                        .filter_map(|name| {
                            all_values
                                .get(&(path.as_str(), name))
                                .map(|value| (name.to_owned(), (*value).to_owned()))
                        })
                        .collect(),
                },
            );
        }
    }
    Ok(result)
}

fn hash_object(root: &Path, path: &str, payload: &[u8]) -> io::Result<String> {
    let path_arg = format!("--path={path}");
    let output = git_object_output_with_stdin(
        root,
        &["hash-object", &path_arg, "--stdin"],
        payload.to_vec(),
        DEFAULT_GIT_TIMEOUT,
        MAX_CAPTURE_BYTES as usize,
    )?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "Git clean conversion failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let object = decode(&output.stdout);
    let object = object.trim();
    if !object_id(object) {
        return Err(refuse("invalid Git clean object identity"));
    }
    Ok(object.to_owned())
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn executable(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
}

fn symlink_bytes(path: &Path) -> io::Result<Vec<u8>> {
    Ok(fs::read_link(path)?.to_string_lossy().as_bytes().to_vec())
}

fn frame_repository(hash: &mut Sha256, path: &str, mode: &str, object: &str) {
    frame(hash, "path", path);
    frame(hash, "mode", mode);
    frame(hash, "object", object);
}

fn gitlink_head(root: &Path, path: &str) -> io::Result<Option<String>> {
    let absolute = root.join(path);
    let Some(entry) = metadata(&absolute)? else {
        return Ok(None);
    };
    if entry.is_symlink() {
        return Err(refuse(
            "symlinked gitlink verification input is unsupported",
        ));
    }
    let marker = metadata(&absolute.join(".git"))?.is_some();
    let top = output(root, &["-C", path, "rev-parse", "--show-toplevel"])?;
    if !top.status.success() {
        return if marker {
            Err(refuse("cannot resolve initialized gitlink repository"))
        } else {
            Ok(None)
        };
    }
    let top = decode(&top.stdout);
    if fs::canonicalize(top.trim())? != fs::canonicalize(absolute)? {
        return Ok(None);
    }
    let head = text(root, &["-C", path, "rev-parse", "--verify", "HEAD"])?;
    let head = head.trim();
    if !object_id(head) {
        return Err(refuse("invalid initialized gitlink HEAD"));
    }
    Ok(Some(head.to_owned()))
}

fn content_state(
    root: &Path,
    width: usize,
    tracked: &BTreeMap<String, IndexEntry>,
    untracked: &[String],
    changed: &BTreeSet<String>,
) -> io::Result<(String, String)> {
    let paths = sorted(
        tracked
            .keys()
            .cloned()
            .chain(untracked.iter().cloned())
            .collect(),
    );
    let before = attributes(root, &paths)?;
    let mut fast_paths = Vec::new();
    let mut content = framed("semctx:verification-content-state:v1");
    let mut repository = framed("semctx:verification-repository-state:v1");
    for path in paths {
        let indexed = tracked.get(&path);
        if let Some(indexed) = indexed.filter(|entry| entry.mode == "160000") {
            if changed.contains(&path)
                || gitlink_head(root, &path)?.is_some_and(|head| head != indexed.object)
            {
                return Err(refuse("changed gitlink verification input is unsupported"));
            }
            frame(&mut content, "path", &path);
            frame(&mut content, "mode", &indexed.mode);
            frame(&mut content, "gitlink", &indexed.object);
            frame_repository(&mut repository, &path, &indexed.mode, &indexed.object);
            continue;
        }
        let absolute = root.join(&path);
        let stat = metadata(&absolute)?;
        let (mode, kind, payload) = match (&stat, indexed) {
            (None, Some(indexed)) if indexed.skip_worktree => {
                let payload = bytes(root, &["cat-file", "blob", &indexed.object])?;
                (
                    indexed.mode.clone(),
                    if indexed.mode == "120000" {
                        "symlink"
                    } else {
                        "file"
                    },
                    payload,
                )
            }
            (None, _) => continue,
            (Some(stat), Some(indexed)) if indexed.mode == "120000" => {
                let payload = if stat.is_symlink() {
                    symlink_bytes(&absolute)?
                } else {
                    fs::read(&absolute)?
                };
                ("120000".to_owned(), "symlink", payload)
            }
            (Some(stat), _) if stat.is_symlink() => {
                ("120000".to_owned(), "symlink", symlink_bytes(&absolute)?)
            }
            (Some(stat), _) if stat.is_file() => {
                let executable = if cfg!(windows) {
                    indexed.is_some_and(|entry| entry.mode == "100755")
                } else {
                    executable(stat)
                };
                (
                    if executable { "100755" } else { "100644" }.to_owned(),
                    "file",
                    fs::read(&absolute)?,
                )
            }
            _ => return Err(refuse("unsupported verification input")),
        };
        frame(&mut content, "path", &path);
        frame(&mut content, "mode", &mode);
        frame(&mut content, "kind", kind);
        frame(&mut content, "content", &payload);
        let attributes = before
            .get(&path)
            .ok_or_else(|| refuse("missing Git attributes"))?;
        let object = if stat.is_none()
            && indexed.is_some_and(|entry| entry.mode == mode)
            && !changed.contains(&path)
        {
            indexed
                .ok_or_else(|| refuse("missing indexed input"))?
                .object
                .clone()
        } else if stat.as_ref().is_some_and(Metadata::is_file)
            && mode != "120000"
            && attributes.identity_conversion()
            && (!payload.contains(&b'\r')
                || indexed.is_some_and(|entry| {
                    entry.mode == mode
                        && !changed.contains(&path)
                        && blob_id(&payload, width, BlobContent::Raw) == entry.object
                }))
        {
            fast_paths.push(path.clone());
            blob_id(&payload, width, BlobContent::Raw)
        } else {
            let object = hash_object(root, &path, &payload)?;
            if stat.as_ref().is_some_and(Metadata::is_file)
                && indexed.is_some_and(|entry| {
                    entry.mode == mode
                        && entry.object != object
                        && !changed.contains(&path)
                        && payload.contains(&b'\r')
                        && attributes.identity_conversion()
                        && blob_id(&payload, width, BlobContent::Raw) == entry.object
                })
            {
                fast_paths.push(path.clone());
                indexed
                    .ok_or_else(|| refuse("missing indexed input"))?
                    .object
                    .clone()
            } else {
                object
            }
        };
        frame_repository(&mut repository, &path, &mode, &object);
    }
    if !fast_paths.is_empty() {
        let after = attributes(root, &fast_paths)?;
        if fast_paths
            .iter()
            .any(|path| before.get(path) != after.get(path))
        {
            return Err(refuse("Git attributes changed during capture"));
        }
    }
    Ok((finish(content), finish(repository)))
}

pub fn capture_verification_git_state(root: &Path) -> io::Result<Value> {
    let head = text(root, &["rev-parse", "--verify", "HEAD"])?;
    let head = head.trim();
    if !matches!(head.len(), 40 | 64) || !object_id(head) {
        return Err(refuse("invalid Git HEAD"));
    }
    let diff = bytes(
        root,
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
    let analyzed = text(
        root,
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
    let raw = text(
        root,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?;
    let mut untracked = records(&raw)?.map(normalize).collect::<Vec<_>>();
    untracked.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    let mut working = framed("semctx:verification-working-state:v1");
    frame(&mut working, "tracked-diff", diff);
    for path in &untracked {
        let absolute = root.join(path);
        let stat = fs::symlink_metadata(&absolute)?;
        frame(&mut working, "untracked-path", path);
        if stat.is_symlink() {
            frame(&mut working, "untracked-kind", "symlink");
            frame(&mut working, "untracked-target", symlink_bytes(&absolute)?);
        } else if stat.is_file() {
            frame(
                &mut working,
                "untracked-kind",
                if executable(&stat) {
                    "file:100755"
                } else {
                    "file:100644"
                },
            );
            frame(&mut working, "untracked-content", fs::read(&absolute)?);
        } else {
            return Err(refuse("unsupported untracked verification input"));
        }
    }
    let tracked = tracked_entries(root)?;
    let changed = text(
        root,
        &[
            "diff",
            "--name-only",
            "-z",
            "--relative",
            "--no-ext-diff",
            "--no-textconv",
            "--",
            ".",
        ],
    )?;
    let changed = records(&changed)?.map(normalize).collect();
    let (content, repository) = content_state(root, head.len(), &tracked, &untracked, &changed)?;
    let mut indexed = framed("semctx:verification-repository-state:v1");
    for path in sorted(tracked.keys().cloned().collect()) {
        let entry = &tracked[&path];
        frame_repository(&mut indexed, &path, &entry.mode, &entry.object);
    }
    let tree = text(root, &["ls-tree", "-r", "-z", "--full-tree", "HEAD"])?;
    let mut tree_entries = Vec::new();
    for record in records(&tree)? {
        let (header, path) = record
            .split_once('\t')
            .ok_or_else(|| refuse("invalid Git tree entry"))?;
        let fields = header.split(' ').collect::<Vec<_>>();
        let [mode, "blob" | "commit", object] = fields.as_slice() else {
            return Err(refuse("invalid Git tree entry"));
        };
        if mode.len() != 6
            || !mode.bytes().all(|byte| byte.is_ascii_digit())
            || !object_id(object)
            || path.is_empty()
        {
            return Err(refuse("invalid Git tree entry"));
        }
        tree_entries.push((normalize(path), (*mode).to_owned(), (*object).to_owned()));
    }
    let mut tree = framed("semctx:verification-repository-state:v1");
    tree_entries.sort_by(|left, right| left.0.encode_utf16().cmp(right.0.encode_utf16()));
    for (path, mode, object) in tree_entries {
        frame_repository(&mut tree, &path, &mode, &object);
    }
    Ok(json!({
        "headCommit": head,
        "analyzedSourceHash": super::fingerprint_verification_source(head, analyzed.as_bytes()),
        "workingStateHash": finish(working),
        "contentStateHash": content,
        "repositoryStateHash": repository,
        "indexStateHash": finish(indexed),
        "headTreeHash": finish(tree),
    }))
}

#[derive(Debug)]
struct RecordableGitRefusal(String);

impl std::fmt::Display for RecordableGitRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for RecordableGitRefusal {}

pub fn is_recordable_git_refusal(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<RecordableGitRefusal>())
}

fn unsafe_record(message: impl Into<String>) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        RecordableGitRefusal(message.into()),
    )
}

fn ensure_recordable_inputs(root: &Path, head: &str) -> io::Result<()> {
    let raw_untracked = text(
        root,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?;
    let untracked = sorted(records(&raw_untracked)?.map(normalize).collect());
    if !untracked.is_empty() {
        return Err(unsafe_record(format!(
            "untracked files are outside the recordable verification scope: {}",
            untracked.join(", ")
        )));
    }
    let flags = text(root, &["ls-files", "-v", "-z", "--", "."])?;
    let hidden: Vec<String> = records(&flags)?
        .filter(|record| !record.starts_with("H "))
        .filter_map(|record| record.get(2..).map(normalize))
        .collect();
    if !hidden.is_empty() {
        return Err(unsafe_record(format!(
            "hidden tracked entries are outside the recordable verification scope: {}",
            sorted(hidden).join(", ")
        )));
    }
    let ita_visible = bytes(
        root,
        &[
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ita-visible-in-index",
            head,
            "--",
            ".",
        ],
    )?;
    let ita_invisible = bytes(
        root,
        &[
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ita-invisible-in-index",
            head,
            "--",
            ".",
        ],
    )?;
    if ita_visible != ita_invisible {
        return Err(unsafe_record(
            "intent-to-add index entries are outside the recordable verification scope",
        ));
    }
    Ok(())
}

/// Fast preflight check verifying the working tree has no untracked files,
/// hidden tracked entries, or intent-to-add index entries before paying for
/// full repository hashing or indexing.
pub fn check_recordable_git_inputs(root: &Path) -> io::Result<()> {
    let head = text(root, &["rev-parse", "--verify", "HEAD"])?;
    let head = head.trim();
    if !matches!(head.len(), 40 | 64) || !object_id(head) {
        return Err(refuse("invalid Git HEAD"));
    }
    ensure_recordable_inputs(root, head)
}

pub fn capture_recordable_verification_git_state(root: &Path) -> io::Result<Value> {
    // Fail fast on untracked, hidden, or intent-to-add entries before reading
    // and hashing every tracked file in the repository.
    let initial_head = text(root, &["rev-parse", "--verify", "HEAD"])?;
    let initial_head = initial_head.trim();
    if !matches!(initial_head.len(), 40 | 64) || !object_id(initial_head) {
        return Err(refuse("invalid Git HEAD"));
    }
    ensure_recordable_inputs(root, initial_head)?;
    let first = capture_verification_git_state(root)?;
    let head = first["headCommit"]
        .as_str()
        .ok_or_else(|| refuse("missing headCommit in captured state"))?;
    if head != initial_head {
        return Err(unsafe_record(
            "repository changed during recordable git capture",
        ));
    }
    ensure_recordable_inputs(root, head)?;
    let second = capture_verification_git_state(root)?;
    ensure_recordable_inputs(root, head)?;
    if first != second {
        return Err(unsafe_record(
            "repository changed during recordable git capture",
        ));
    }
    Ok(second)
}
