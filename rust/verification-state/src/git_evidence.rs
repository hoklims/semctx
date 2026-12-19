use semctx_git_observation::require_no_replacement_refs;
pub use semctx_git_observation::stderr_is_only_crlf_conversion_warning;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;

const MAX_CAPTURE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SINGLE_PREIMAGE_BYTES: usize = 1024 * 1024;

mod general;
pub use general::{
    capture_recordable_verification_git_state, capture_verification_git_state,
    check_recordable_git_inputs, is_recordable_git_refusal,
};

#[derive(PartialEq, Eq)]
struct GitEntry<'a> {
    path: &'a str,
    mode: &'a str,
    object: &'a str,
}

fn refuse(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn git_bytes(root: &Path, args: &[&str], max_stream_bytes: usize) -> io::Result<Vec<u8>> {
    let git_args: Vec<_> = ["--no-optional-locks", "-c", "core.fsmonitor=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let output = semctx_git_observation::git_object_output(root, &git_args, max_stream_bytes)?;
    if !output.status.success() || !stderr_is_only_crlf_conversion_warning(&output.stderr) {
        return Err(io::Error::other(format!(
            "Git verification command failed: {}",
            args[0]
        )));
    }
    Ok(output.stdout)
}

fn git(root: &Path, args: &[&str]) -> io::Result<String> {
    String::from_utf8(git_bytes(root, args, MAX_CAPTURE_BYTES as usize)?).map_err(io::Error::other)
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
    entries_with_links(raw, tree, width, |_| false)
}

fn entries_with_links(
    raw: &str,
    tree: bool,
    width: usize,
    accepts_link: impl Fn(&GitEntry<'_>) -> bool,
) -> io::Result<Vec<GitEntry<'_>>> {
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
        let entry = GitEntry { path, mode, object };
        if !(matches!(mode, "100644" | "100755") || mode == "120000" && accepts_link(&entry))
            || !oid(object, width)
            || path.contains(['\\', ':', '\u{feff}'])
            || path
                .split('/')
                .any(|part| matches!(part, "" | "." | ".." | ".git"))
        {
            return Err(refuse("unsupported tracked path, mode or object"));
        }
        entries.push(entry);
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
    for chunk in entries.chunks(65_536) {
        let mut request = Vec::new();
        let mut expected = std::collections::BTreeSet::new();
        for entry in chunk {
            expected.insert(entry.path);
            request.extend_from_slice(entry.path.as_bytes());
            request.push(0);
        }
        let raw = if chunk.len() <= 32 && request.len() <= 4096 {
            let mut args = vec!["check-attr", "--all", "-z", "--"];
            args.extend(chunk.iter().map(|entry| entry.path));
            git(root, &args)?
        } else {
            let output = semctx_git_observation::git_object_output_with_stdin(
                root,
                &[
                    "--no-optional-locks",
                    "-c",
                    "core.fsmonitor=false",
                    "check-attr",
                    "--all",
                    "-z",
                    "--stdin",
                ],
                request,
                semctx_git_observation::DEFAULT_GIT_TIMEOUT,
                MAX_CAPTURE_BYTES as usize,
            )?;
            if !output.status.success() || !stderr_is_only_crlf_conversion_warning(&output.stderr) {
                return Err(io::Error::other(
                    "Git verification command failed: check-attr",
                ));
            }
            String::from_utf8(output.stdout).map_err(io::Error::other)?
        };
        let mut fields = records(&raw)?;
        while let Some(path) = fields.next() {
            let Some(attribute) = fields.next() else {
                return Err(refuse("incomplete Git attribute output"));
            };
            let Some(value) = fields.next() else {
                return Err(refuse("incomplete Git attribute output"));
            };
            if !expected.contains(path)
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
    if bytes.len() as u64 > remaining {
        return Err(refuse("tracked file exceeded its capture limit"));
    }
    Ok(bytes)
}

#[derive(Clone, Copy)]
enum BlobContent {
    Raw,
    CrlfToLf,
}

fn blob_hex<D: Digest>(bytes: &[u8], content: BlobContent) -> String
where
    sha2::digest::Output<D>: std::fmt::LowerHex,
{
    let crlf_pairs = match content {
        BlobContent::Raw => 0,
        BlobContent::CrlfToLf => bytes.windows(2).filter(|pair| *pair == b"\r\n").count(),
    };
    let mut hash = D::new();
    hash.update(format!("blob {}\0", bytes.len() - crlf_pairs));
    if crlf_pairs == 0 {
        hash.update(bytes);
    } else {
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            if let Some(prefix) = line.strip_suffix(b"\r\n") {
                hash.update(prefix);
                hash.update(b"\n");
            } else {
                hash.update(line);
            }
        }
    }
    format!("{:x}", hash.finalize())
}

fn blob_id(bytes: &[u8], width: usize, content: BlobContent) -> String {
    if width == 40 {
        blob_hex::<sha1::Sha1>(bytes, content)
    } else {
        blob_hex::<Sha256>(bytes, content)
    }
}

fn verify_crlf_checkout(root: &Path, entry: &GitEntry<'_>, bytes: &[u8]) -> io::Result<()> {
    if blob_id(bytes, entry.object.len(), BlobContent::CrlfToLf) != entry.object {
        return Err(refuse("CRLF bytes differ from the indexed Git blob"));
    }
    let path = format!("--path={}", entry.path);
    let checkout = git_bytes(
        root,
        &["cat-file", "--filters", &path, entry.object],
        bytes.len() + 1,
    )?;
    if checkout != bytes {
        return Err(refuse("CRLF bytes differ from the configured Git checkout"));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExpectedWorktree {
    Clean,
    Unstaged,
    Either,
    Staged,
    PreCommit,
    Mixed,
    RestoredToHead,
}

#[derive(Debug)]
struct PartialIndex;

impl std::fmt::Display for PartialIndex {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the effective index differs from the working tree")
    }
}

impl std::error::Error for PartialIndex {}

#[derive(PartialEq, Eq)]
struct Diffs {
    tracked: String,
    analyzed: String,
    unstaged_paths: String,
}

fn capture_diffs(root: &Path, head: &str, expectation: ExpectedWorktree) -> io::Result<Diffs> {
    let diff = |args: &[&str]| {
        if !matches!(
            expectation,
            ExpectedWorktree::Clean
                | ExpectedWorktree::Unstaged
                | ExpectedWorktree::Either
                | ExpectedWorktree::Staged
                | ExpectedWorktree::Mixed
                | ExpectedWorktree::RestoredToHead
        ) {
            return git(root, args);
        }
        let args: Vec<_> = ["-c", "diff.autoRefreshIndex=false"]
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        git(root, &args)
    };
    let tracked = diff(&[
        "diff",
        "HEAD",
        "--relative",
        "--binary",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--",
        ".",
    ])?;
    let analyzed = diff(&[
        "diff",
        "--relative",
        "--unified=0",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        head,
        "--",
    ])?;
    let unstaged_paths = if matches!(
        expectation,
        ExpectedWorktree::Unstaged
            | ExpectedWorktree::Staged
            | ExpectedWorktree::Either
            | ExpectedWorktree::Mixed
            | ExpectedWorktree::RestoredToHead
    ) {
        let stats = git(
            root,
            &[
                "-c",
                "diff.autoRefreshIndex=false",
                "diff",
                "--numstat",
                "-z",
                "--relative",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--",
                ".",
            ],
        )?;
        let mut paths = String::new();
        for entry in records(&stats)? {
            let mut columns = entry.splitn(3, '\t');
            let valid_count = |count: &str| {
                count == "-" || !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit())
            };
            let inserted = columns.next().filter(|count| valid_count(count));
            let deleted = columns.next().filter(|count| valid_count(count));
            let path = columns.next().filter(|path| !path.is_empty());
            match (inserted, deleted, path) {
                (Some(_), Some(_), Some(path)) => {
                    paths.push_str(path);
                    paths.push('\0');
                }
                _ => return Err(refuse("invalid Git unstaged diff statistics")),
            }
        }
        paths
    } else if expectation != ExpectedWorktree::Clean {
        git(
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
        )?
    } else {
        String::new()
    };
    Ok(Diffs {
        tracked,
        analyzed,
        unstaged_paths,
    })
}

fn frame_entry(hash: &mut Sha256, entry: &GitEntry<'_>, object: &str) {
    frame(hash, "path", entry.path);
    frame(hash, "mode", entry.mode);
    frame(hash, "object", object);
}

fn exact_worktree_root(root: &Path) -> io::Result<std::path::PathBuf> {
    let root = root.canonicalize()?;
    let git_root = git(&root, &["rev-parse", "--show-toplevel"])?;
    if Path::new(git_root.trim_end_matches(['\r', '\n'])).canonicalize()? != root {
        return Err(refuse("expected exact Git worktree root"));
    }
    Ok(root)
}

const UNTRACKED: [&str; 6] = [
    "ls-files",
    "--others",
    "--exclude-standard",
    "-z",
    "--",
    ".",
];

#[derive(Debug)]
struct UntrackedNotRecordable;

impl std::fmt::Display for UntrackedNotRecordable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("non-ignored untracked paths cannot be recorded")
    }
}

impl std::error::Error for UntrackedNotRecordable {}

#[cfg(unix)]
mod untracked_refusal;
#[cfg(unix)]
pub use untracked_refusal::observe_untracked_record_refusal;
#[cfg(windows)]
mod untracked_refusal_windows;
#[cfg(windows)]
pub use untracked_refusal_windows::observe_untracked_record_refusal;

fn capture_git_state(root: &Path, expectation: ExpectedWorktree) -> io::Result<(Value, Vec<u8>)> {
    capture_tracked_state(
        root,
        expectation,
        "",
        MAX_CAPTURE_BYTES,
        None,
        read_tracked_file,
    )
}

#[cfg(unix)]
mod clean_doc_links;
#[cfg(unix)]
pub use clean_doc_links::{CleanDocLinks, capture_clean_doc_links};

fn capture_tracked_state(
    root: &Path,
    expectation: ExpectedWorktree,
    untracked_inventory: &str,
    capture_limit: u64,
    clean_preimage: Option<&mut Sha256>,
    read_file: impl FnMut(&Path, &GitEntry<'_>, u64) -> io::Result<Vec<u8>>,
) -> io::Result<(Value, Vec<u8>)> {
    capture_tracked_state_with_links(
        root,
        expectation,
        untracked_inventory,
        capture_limit,
        clean_preimage,
        read_file,
        |_| false,
    )
}

fn capture_tracked_state_with_links(
    root: &Path,
    expectation: ExpectedWorktree,
    untracked_inventory: &str,
    capture_limit: u64,
    mut clean_preimage: Option<&mut Sha256>,
    mut read_file: impl FnMut(&Path, &GitEntry<'_>, u64) -> io::Result<Vec<u8>>,
    accepts_link: impl Fn(&GitEntry<'_>) -> bool,
) -> io::Result<(Value, Vec<u8>)> {
    let root = exact_worktree_root(root)?;
    require_no_replacement_refs(&root)?;
    let head_raw = git(&root, &["rev-parse", "--verify", "HEAD"])?;
    let head = head_raw.trim_end_matches(['\r', '\n']);
    if !matches!(head.len(), 40 | 64) || !oid(head, head.len()) {
        return Err(refuse("invalid Git HEAD"));
    }
    if git(&root, &UNTRACKED)? != untracked_inventory {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            UntrackedNotRecordable,
        ));
    }
    let index_args = ["ls-files", "--stage", "-z", "--", "."];
    let index_raw = git(&root, &index_args)?;
    let index = entries_with_links(&index_raw, false, head.len(), &accepts_link)?;
    let tree_raw = git(&root, &["ls-tree", "-r", "-z", "--full-tree", head])?;
    let head_tree = entries_with_links(&tree_raw, true, head.len(), &accepts_link)?;
    let staged = matches!(
        expectation,
        ExpectedWorktree::Staged | ExpectedWorktree::PreCommit
    );
    let index_differs = matches!(
        expectation,
        ExpectedWorktree::Mixed | ExpectedWorktree::RestoredToHead
    );
    if !staged && !index_differs && index != head_tree {
        return Err(refuse(
            "staged changes are outside native verification scope",
        ));
    }

    if index_differs && index == head_tree {
        return Err(refuse("mixed Git observation requires staged changes"));
    }
    let config_args = ["config", "--null", "--name-only", "--list"];
    let config = git(&root, &config_args)?;
    verify_attrs(&root, &index)?;
    let initial_diffs = if expectation == ExpectedWorktree::Clean {
        None
    } else {
        let diffs = capture_diffs(&root, head, expectation)?;
        match (
            diffs.tracked.is_empty(),
            diffs.analyzed.is_empty(),
            diffs.unstaged_paths.is_empty(),
        ) {
            (false, false, false) if expectation == ExpectedWorktree::PreCommit => {
                return Err(io::Error::other(PartialIndex));
            }
            (false, false, false) if !staged && expectation != ExpectedWorktree::RestoredToHead => {
            }
            (true, true, false) if expectation == ExpectedWorktree::RestoredToHead => (),
            (false, false, true) if staged => (),
            (true, true, true) if staged || expectation == ExpectedWorktree::Either => (),
            _ => {
                return Err(refuse(
                    "expected a complete observation of unstaged tracked changes",
                ));
            }
        }
        Some(diffs)
    };
    let mut observed_paths = std::collections::BTreeSet::new();
    if let Some(diffs) = &initial_diffs {
        for path in records(&diffs.unstaged_paths)? {
            if path.is_empty() || !observed_paths.insert(path) {
                return Err(refuse("invalid unstaged Git paths"));
            }
        }
    }

    if clean_preimage.is_some()
        && (expectation != ExpectedWorktree::Unstaged || observed_paths.len() != 1)
    {
        return Err(refuse(
            "clean preimage requires exactly one unstaged tracked edit",
        ));
    }
    let mut amount = 0;
    let mut content = framed("semctx:verification-content-state:v1");
    let mut repository = framed("semctx:verification-repository-state:v1");
    let mut indexed = repository.clone();
    for entry in &index {
        let bytes = read_file(&root, entry, capture_limit - amount)?;
        amount += bytes.len() as u64;
        let mut object = blob_id(&bytes, head.len(), BlobContent::Raw);
        if entry.mode != "120000" && bytes.contains(&b'\r') {
            if observed_paths.contains(entry.path) {
                return Err(refuse(
                    "dirty inputs with CR bytes are outside native verification scope",
                ));
            }
            if object != entry.object {
                verify_crlf_checkout(&root, entry, &bytes)?;
                object = entry.object.to_owned();
            }
        }
        let changed = observed_paths.remove(entry.path);
        if (object != entry.object) != changed {
            return Err(refuse("tracked content differs from the observed Git diff"));
        }
        if let Some(preimage) = clean_preimage.as_deref_mut() {
            if changed {
                let previous = semctx_git_observation::read_local_git_blob(
                    &root,
                    entry.object,
                    MAX_SINGLE_PREIMAGE_BYTES + 1,
                )?;
                if previous.len() > MAX_SINGLE_PREIMAGE_BYTES {
                    return Err(refuse("clean preimage exceeds the single source limit"));
                }
                frame_tracked_content(preimage, entry, &previous);
            } else {
                frame_tracked_content(preimage, entry, &bytes);
            }
        }
        frame_tracked_content(&mut content, entry, &bytes);
        frame_entry(&mut repository, entry, &object);
        frame_entry(&mut indexed, entry, entry.object);
    }
    if !observed_paths.is_empty() {
        return Err(refuse(
            "Git diff includes paths outside the native input scope",
        ));
    }

    let diffs = capture_diffs(&root, head, expectation)?;
    verify_attrs(&root, &index)?;
    let stable_diffs = match initial_diffs {
        Some(initial) => initial == diffs,
        None => diffs.tracked.is_empty() && diffs.analyzed.is_empty(),
    };
    if !stable_diffs
        || git(&root, &["rev-parse", "--verify", "HEAD"])? != head_raw
        || git(&root, &index_args)? != index_raw
        || git(&root, &config_args)? != config
        || git(&root, &UNTRACKED)? != untracked_inventory
    {
        return Err(refuse("repository changed during Git verification capture"));
    }

    let source_hash = fingerprint_verification_source(head, diffs.analyzed.as_bytes());
    let mut working = framed("semctx:verification-working-state:v1");
    frame(&mut working, "tracked-diff", diffs.tracked);
    require_no_replacement_refs(&root)?;
    let mut head_tree_hash = framed("semctx:verification-repository-state:v1");
    for entry in head_tree {
        frame_entry(&mut head_tree_hash, &entry, entry.object);
    }
    let indexed = finish(indexed);
    let state = json!({
        "headCommit": head,
        "analyzedSourceHash": source_hash,
        "workingStateHash": finish(working),
        "contentStateHash": finish(content),
        "repositoryStateHash": finish(repository),
        "indexStateHash": indexed,
        "headTreeHash": finish(head_tree_hash),
    });
    Ok((state, diffs.analyzed.into_bytes()))
}

fn frame_tracked_content(hash: &mut Sha256, entry: &GitEntry<'_>, bytes: &[u8]) {
    frame(hash, "path", entry.path);
    frame(hash, "mode", entry.mode);
    frame(
        hash,
        "kind",
        if entry.mode == "120000" {
            "symlink"
        } else {
            "file"
        },
    );
    frame(hash, "content", bytes);
}

pub fn capture_single_unstaged_git_observation_with_clean_preimage(
    root: &Path,
) -> io::Result<((Value, Vec<u8>), Value)> {
    let mut clean_content = framed("semctx:verification-content-state:v1");
    let (observed, patch) = capture_tracked_state(
        root,
        ExpectedWorktree::Unstaged,
        "",
        MAX_CAPTURE_BYTES,
        Some(&mut clean_content),
        read_tracked_file,
    )?;
    let head = observed["headCommit"]
        .as_str()
        .ok_or_else(|| refuse("missing Git HEAD"))?;
    let mut working = framed("semctx:verification-working-state:v1");
    frame(&mut working, "tracked-diff", []);
    let clean = json!({
        "headCommit": head,
        "analyzedSourceHash": fingerprint_verification_source(head, &[]),
        "workingStateHash": finish(working),
        "contentStateHash": finish(clean_content),
        "repositoryStateHash": observed["indexStateHash"],
        "indexStateHash": observed["indexStateHash"],
        "headTreeHash": observed["headTreeHash"],
    });
    Ok(((observed, patch), clean))
}

pub fn fingerprint_verification_source(head: &str, patch: &[u8]) -> String {
    let mut source = framed("semctx:verification-analyzed-source:v1");
    frame(&mut source, "head", head);
    frame(&mut source, "diff", patch);
    finish(source)
}

pub fn capture_clean_git_state(root: &Path) -> io::Result<Value> {
    capture_git_state(root, ExpectedWorktree::Clean).map(|(state, _)| state)
}

/// Bind expected checkout bytes to the very reads that verify the clean Git
/// tree. Only Git's verified checkout conversion can explain a CRLF difference
/// from the committed blob. An ignored path cannot satisfy a required input.
pub fn capture_clean_git_inputs(
    root: &Path,
    mut required: std::collections::BTreeMap<&str, &str>,
) -> io::Result<Value> {
    if required.is_empty() {
        return Err(refuse("no tracked inputs were requested"));
    }
    let (state, diff) = capture_tracked_state(
        root,
        ExpectedWorktree::Either,
        "",
        MAX_CAPTURE_BYTES,
        None,
        |root, entry, remaining| {
            let bytes = read_tracked_file(root, entry, remaining)?;
            if let Some(expected) = required.remove(entry.path)
                && expected.as_bytes() != bytes
            {
                return Err(refuse("tracked input differs from captured checkout bytes"));
            }
            Ok(bytes)
        },
    )?;
    if !required.is_empty() || !diff.is_empty() {
        return Err(refuse("expected a complete set of clean tracked inputs"));
    }
    Ok(state)
}

pub fn capture_dirty_git_state(root: &Path) -> io::Result<Value> {
    capture_dirty_git_observation(root).map(|(state, _)| state)
}

pub fn capture_dirty_git_observation(root: &Path) -> io::Result<(Value, Vec<u8>)> {
    capture_git_state(root, ExpectedWorktree::Unstaged)
}

pub fn capture_recordable_git_observation(root: &Path) -> io::Result<(Value, Vec<u8>)> {
    capture_git_state(root, ExpectedWorktree::Either)
}

pub fn capture_staged_git_state(root: &Path) -> io::Result<Value> {
    capture_staged_git_observation(root).map(|(state, _)| state)
}

pub fn capture_pre_commit_git_state(root: &Path) -> io::Result<Option<Value>> {
    match capture_git_state(root, ExpectedWorktree::PreCommit) {
        Ok((state, _)) => Ok(Some(state)),
        Err(error)
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<PartialIndex>()) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub fn capture_staged_git_observation(root: &Path) -> io::Result<(Value, Vec<u8>)> {
    capture_git_state(root, ExpectedWorktree::Staged)
}

pub fn capture_mixed_git_observation(root: &Path) -> io::Result<(Value, Vec<u8>)> {
    capture_git_state(root, ExpectedWorktree::Mixed)
}

pub fn capture_restored_worktree_git_observation(root: &Path) -> io::Result<(Value, Vec<u8>)> {
    capture_git_state(root, ExpectedWorktree::RestoredToHead)
}

fn local_commit_tree(root: &Path, object: &str) -> io::Result<(std::path::PathBuf, String)> {
    if !matches!(object.len(), 40 | 64) || !oid(object, object.len()) {
        return Err(refuse("invalid Git commit object id"));
    }
    let root = exact_worktree_root(root)?;
    require_no_replacement_refs(&root)?;
    let format = git(&root, &["rev-parse", "--show-object-format"])?;
    let width = match format.trim_end_matches(['\r', '\n']) {
        "sha1" => 40,
        "sha256" => 64,
        _ => return Err(refuse("unsupported Git object format")),
    };
    if object.len() != width {
        return Err(refuse("commit id width differs from the Git object format"));
    }
    let kind = git(&root, &["cat-file", "-t", object])?;
    if kind.trim_end_matches(['\r', '\n']) != "commit" {
        return Err(refuse("Git object is not a commit"));
    }
    let tree = git(&root, &["ls-tree", "-r", "-z", "--full-tree", object])?;
    Ok((root, tree))
}

pub fn capture_commit_tree_hash(root: &Path, object: &str) -> io::Result<String> {
    let (root, tree) = local_commit_tree(root, object)?;
    let width = object.len();
    let mut hash = framed("semctx:verification-repository-state:v1");
    for entry in entries(&tree, true, width)? {
        frame_entry(&mut hash, &entry, entry.object);
    }
    require_no_replacement_refs(&root)?;
    Ok(finish(hash))
}

pub fn reconstruct_clean_parent_git_state(
    root: &Path,
    head: &str,
    parent: &str,
) -> io::Result<Value> {
    let width = head.len();
    if head == parent || !matches!(width, 40 | 64) || !oid(head, width) || !oid(parent, width) {
        return Err(refuse("invalid Git parent coordinates"));
    }
    let root = exact_worktree_root(root)?;
    require_no_replacement_refs(&root)?;
    let kind = git_bytes(&root, &["cat-file", "-t", head], 4096)?;
    if !matches!(kind.as_slice(), b"commit\n" | b"commit\r\n") {
        return Err(refuse("child object is not a Git commit"));
    }
    let commit = git_bytes(&root, &["cat-file", "commit", head], 1024 * 1024)?;
    let mut headers = commit.split(|byte| *byte == b'\n');
    if !headers
        .next()
        .and_then(|line| line.strip_prefix(b"tree "))
        .and_then(|tree| std::str::from_utf8(tree).ok())
        .is_some_and(|tree| oid(tree, width))
        || headers
            .next()
            .and_then(|line| line.strip_prefix(b"parent "))
            != Some(parent.as_bytes())
        || headers
            .take_while(|line| !line.is_empty())
            .any(|line| line.starts_with(b"parent "))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected the recorded immediate single parent",
        ));
    }
    reconstruct_clean_commit_git_state(&root, parent)
}

pub fn reconstruct_checked_out_clean_git_state(root: &Path) -> io::Result<Value> {
    let root = exact_worktree_root(root)?;
    let observed = git(&root, &["rev-parse", "--verify", "HEAD"])?;
    let head = observed.trim_end_matches(['\r', '\n']);
    let state = reconstruct_clean_commit_git_state(&root, head)?;
    if git(&root, &["rev-parse", "--verify", "HEAD"])? != observed {
        return Err(refuse(
            "Git HEAD changed during clean source reconstruction",
        ));
    }
    Ok(state)
}

fn reconstruct_clean_commit_git_state(root: &Path, object: &str) -> io::Result<Value> {
    let (root, tree) = local_commit_tree(root, object)?;
    let mut remaining = MAX_CAPTURE_BYTES;
    let mut content = framed("semctx:verification-content-state:v1");
    let mut repository = framed("semctx:verification-repository-state:v1");
    for entry in entries(&tree, true, object.len())? {
        let bytes = semctx_git_observation::read_local_git_blob(
            &root,
            entry.object,
            remaining as usize + 1,
        )?;
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .ok_or_else(|| refuse("historical Git content exceeds the capture limit"))?;
        frame(&mut content, "path", entry.path);
        frame(&mut content, "mode", entry.mode);
        frame(&mut content, "kind", "file");
        frame(&mut content, "content", bytes);
        frame_entry(&mut repository, &entry, entry.object);
    }
    require_no_replacement_refs(&root)?;
    let mut working = framed("semctx:verification-working-state:v1");
    frame(&mut working, "tracked-diff", []);
    let tree_hash = finish(repository);
    Ok(json!({
        "headCommit": object,
        "analyzedSourceHash": fingerprint_verification_source(object, &[]),
        "workingStateHash": finish(working),
        "contentStateHash": finish(content),
        "repositoryStateHash": tree_hash,
        "indexStateHash": tree_hash,
        "headTreeHash": tree_hash,
    }))
}

#[cfg(test)]
mod autocrlf_capture {
    use std::process::Command;

    use super::capture_recordable_git_observation;

    #[test]
    fn clean_inputs_require_the_actual_checkout_bytes_and_every_path() {
        use super::capture_clean_git_inputs;
        use std::collections::BTreeMap;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .current_dir(root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.join("no-global"))
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{args:?} {result:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "core.autocrlf", "false"]);
        std::fs::write(root.join(".gitattributes"), "*.sql text eol=crlf\n").unwrap();
        std::fs::write(root.join("x.sql"), "SELECT 1;\n").unwrap();
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "sql",
        ]);
        std::fs::remove_file(root.join("x.sql")).unwrap();
        git(&["checkout-index", "-u", "--", "x.sql"]);
        let bound = BTreeMap::from([("x.sql", "SELECT 1;\r\n")]);
        let exact = capture_clean_git_inputs(root, bound.clone()).unwrap();
        assert_eq!(exact, capture_recordable_git_observation(root).unwrap().0);
        assert!(capture_clean_git_inputs(root, BTreeMap::new()).is_err());
        assert!(
            capture_clean_git_inputs(root, BTreeMap::from([("x.sql", "SELECT 1;\n")])).is_err()
        );
        let mut missing = bound;
        missing.insert("other.sql", "");
        assert!(capture_clean_git_inputs(root, missing).is_err());
        std::fs::write(root.join("x.sql"), "SELECT 2;\n").unwrap();
        assert!(
            capture_clean_git_inputs(root, BTreeMap::from([("x.sql", "SELECT 2;\n")])).is_err()
        );
    }

    #[test]
    fn dirty_verification_capture_survives_autocrlf_conversion_warnings() {
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(root.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.path().join("no-global"))
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{args:?} {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Semctx Test"),
            ("user.email", "semctx-test@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "true"),
        ] {
            git(&["config", key, value]);
        }
        std::fs::write(
            root.path().join("greeting.ts"),
            "export const greeting = 1;\n",
        )
        .unwrap();
        git(&["add", "--", "greeting.ts"]);
        git(&["commit", "-qm", "base"]);
        std::fs::write(
            root.path().join("greeting.ts"),
            "export const greeting = 2;\n",
        )
        .unwrap();
        let (state, patch) = capture_recordable_git_observation(root.path()).unwrap();
        assert_eq!(state["headCommit"].as_str().unwrap().len(), 40);
        assert!(!patch.is_empty());
    }
}
