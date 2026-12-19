use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::publication::{canonical_repository_path, domain_hash, hash_bytes};

const MAX_CAPTURE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct IndexGitState {
    pub head_commit: Option<String>,
    pub working_diff_hash: Option<String>,
    pub tracked_patch: Vec<u8>,
}

pub fn capture_index_git_state(root: &Path) -> io::Result<IndexGitState> {
    capture(root, None, true)
}

/// Captures Git HEAD and working-diff state for freshness checks without
/// running `git diff HEAD` for `tracked_patch` (which is only needed during
/// index publication).
pub fn capture_index_git_status(root: &Path) -> io::Result<IndexGitState> {
    capture(root, None, false)
}

pub fn capture_index_git_state_during_publication(
    root: &Path,
    stage: &Path,
) -> io::Result<IndexGitState> {
    let root = canonical_repository_path(root)?;
    let stage = canonical_repository_path(stage)?;
    let relative = stage.strip_prefix(&root).map_err(invalid)?;
    if relative.parent() != Some(Path::new(".semctx"))
        || !relative
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with(".python-index-") && name.len() > ".python-index-".len()
            })
    {
        return Err(refuse("invalid index publication staging path"));
    }
    capture(
        &root,
        Some(
            relative
                .to_str()
                .ok_or_else(|| refuse("invalid staging path encoding"))?
                .replace('\\', "/"),
        ),
        true,
    )
}

fn capture(
    root: &Path,
    stage: Option<String>,
    include_tracked_patch: bool,
) -> io::Result<IndexGitState> {
    let root = canonical_repository_path(root)?;
    let git_root = worktree_root(&root)?;
    if git_root.is_some() {
        require_ordinary_attributes(&root)?;
    }
    let status = git(
        &root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--",
            ".",
        ],
    )?;
    if !status.status.success() {
        if git_root.is_none()
            && String::from_utf8_lossy(&status.stderr).contains("not a git repository")
        {
            return Ok(IndexGitState {
                head_commit: None,
                working_diff_hash: None,
                tracked_patch: Vec::new(),
            });
        }
        return Err(refuse("cannot capture Git status"));
    }
    if !status.stderr.is_empty() {
        return Err(refuse("unexpected Git status diagnostics"));
    }
    let git_root = git_root.ok_or_else(|| refuse("cannot locate the Git worktree root"))?;
    match fs::symlink_metadata(root.join(".gitmodules")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
        Ok(_) => {
            return Err(refuse(
                "Git submodules are unsupported by the freshness seal",
            ));
        }
    }
    let raw = std::str::from_utf8(&status.stdout).map_err(invalid)?;
    let (head_commit, entries) = status_entries(&root, &git_root, raw, stage.as_deref())?;
    let working_diff_hash = Some(
        domain_hash("working-diff", &json!({"entries": entries}))
            .map_err(|error| invalid(format!("{error:?}")))?,
    );
    let tracked_patch = if let Some(head) = &head_commit {
        let observed = git(&root, &["rev-parse", "--verify", "HEAD"])?;
        if !observed.status.success()
            || !observed.stderr.is_empty()
            || observed.stdout.trim_ascii_end() != head.as_bytes()
        {
            return Err(refuse("repository HEAD changed during Git capture"));
        }
        if !include_tracked_patch {
            Vec::new()
        } else {
            // A restored file can have different stat data. Git diff may otherwise
            // refresh the index even with optional locks disabled.
            let patch = git(
                &root,
                &[
                    "-c",
                    "diff.autoRefreshIndex=false",
                    "diff",
                    "--binary",
                    "--full-index",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "HEAD",
                    "--",
                    ".",
                ],
            )?;
            if !patch.status.success() || !patch.stderr.is_empty() {
                return Err(refuse("cannot capture tracked working diff"));
            }
            patch.stdout
        }
    } else {
        let symbolic = git(&root, &["symbolic-ref", "--quiet", "HEAD"])?;
        let branch = std::str::from_utf8(&symbolic.stdout)
            .map_err(invalid)?
            .trim_end();
        if !symbolic.status.success()
            || !symbolic.stderr.is_empty()
            || !branch.starts_with("refs/heads/")
        {
            return Err(refuse("cannot observe unborn repository HEAD"));
        }
        let reference = git(&root, &["show-ref", "--verify", "--quiet", branch])?;
        if reference.status.code() != Some(1)
            || !reference.stdout.is_empty()
            || !reference.stderr.is_empty()
        {
            return Err(refuse("unborn repository HEAD changed during Git capture"));
        }
        Vec::new()
    };
    Ok(IndexGitState {
        head_commit,
        working_diff_hash,
        tracked_patch,
    })
}

fn git(root: &Path, args: &[&str]) -> io::Result<std::process::Output> {
    // Git writes "LF will be replaced by CRLF" to stderr when core.autocrlf is
    // true (the Git for Windows default). This capture treats any stderr as refusal.
    let args: Vec<_> = [
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.safecrlf=false",
    ]
    .into_iter()
    .chain(args.iter().copied())
    .collect();
    semctx_git_observation::git_output(root, &args, MAX_CAPTURE_BYTES)
}

fn require_ordinary_attributes(root: &Path) -> io::Result<()> {
    let tracked = git(root, &["ls-files", "--cached", "-z", "--", "."])?;
    if !tracked.status.success() || !tracked.stderr.is_empty() {
        return Err(refuse("cannot inspect tracked Git attributes"));
    }
    let names = std::str::from_utf8(&tracked.stdout).map_err(invalid)?;
    let paths = if names.is_empty() {
        Vec::new()
    } else {
        names
            .strip_suffix('\0')
            .ok_or_else(|| refuse("incomplete tracked Git inventory"))?
            .split('\0')
            .collect::<Vec<_>>()
    };
    // NUL-delimited stdin avoids command-line size limits without starting
    // a separate Git process for every 32 paths. Validate every returned
    // record against the exact inventory sent in this request.
    for paths in paths.chunks(65_536) {
        let mut request = Vec::new();
        let mut expected = std::collections::BTreeSet::new();
        for path in paths {
            if path.is_empty() {
                return Err(refuse("empty tracked path"));
            }
            expected.insert(*path);
            request.extend_from_slice(path.as_bytes());
            request.push(0);
        }
        // A small inventory fits in the original single invocation. Avoid
        // creating an additional writer thread and pipe for that case.
        let observed = if paths.len() <= 32 && request.len() <= 4096 {
            let mut args = vec!["check-attr", "--all", "-z", "--"];
            args.extend_from_slice(paths);
            git(root, &args)?
        } else {
            semctx_git_observation::git_object_output_with_stdin(
                root,
                &[
                    "-c",
                    "core.fsmonitor=false",
                    "-c",
                    "core.autocrlf=false",
                    "-c",
                    "core.safecrlf=false",
                    "check-attr",
                    "--all",
                    "-z",
                    "--stdin",
                ],
                request,
                semctx_git_observation::DEFAULT_GIT_TIMEOUT,
                MAX_CAPTURE_BYTES,
            )?
        };
        if !observed.status.success() || !observed.stderr.is_empty() {
            return Err(refuse("cannot inspect tracked Git attributes"));
        }
        let output = std::str::from_utf8(&observed.stdout).map_err(invalid)?;
        if output.is_empty() {
            continue;
        }
        let fields = output
            .strip_suffix('\0')
            .ok_or_else(|| refuse("incomplete Git attributes"))?
            .split('\0')
            .collect::<Vec<_>>();
        let mut attributes = fields.chunks_exact(3);
        if !attributes.remainder().is_empty()
            || attributes.any(|entry| {
                !expected.contains(entry[0])
                    || entry[1].is_empty()
                    || entry[2].is_empty()
                    || matches!(entry[1], "filter" | "ident" | "working-tree-encoding")
            })
        {
            return Err(refuse("unsupported Git conversion attributes"));
        }
    }
    Ok(())
}

fn worktree_root(root: &Path) -> io::Result<Option<PathBuf>> {
    for candidate in root.ancestors() {
        match fs::symlink_metadata(candidate.join(".git")) {
            Ok(_) => return Ok(Some(candidate.to_owned())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn status_entries(
    root: &Path,
    git_root: &Path,
    raw: &str,
    stage: Option<&str>,
) -> io::Result<(Option<String>, Vec<Value>)> {
    let raw = raw
        .strip_suffix('\0')
        .ok_or_else(|| refuse("incomplete Git porcelain status"))?;
    let mut records = raw.split('\0');
    let mut head = None;
    let mut entries = Vec::new();
    let mut remaining = MAX_CAPTURE_BYTES as u64;
    while let Some(record) = records.next() {
        if let Some(oid) = record.strip_prefix("# branch.oid ") {
            if head.is_some()
                || oid != "(initial)" && (!matches!(oid.len(), 40 | 64) || !crate::hexadecimal(oid))
            {
                return Err(refuse("invalid Git HEAD object id"));
            }
            head = Some((oid != "(initial)").then(|| oid.to_owned()));
            continue;
        }
        if record.starts_with("# ") {
            continue;
        }
        let (path, changed, untracked, original) = parse_entry(record, &mut records)?;
        let (relative, absolute) = status_path(root, git_root, path)?;
        if stage.is_some_and(|stage| {
            relative == stage
                || relative
                    .strip_prefix(stage)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        }) {
            if !untracked || original.is_some() {
                return Err(refuse("index publication staging path must be untracked"));
            }
            continue;
        }
        let original = original
            .map(|path| status_path(root, git_root, path).map(|(relative, _)| relative))
            .transpose()?;
        if runtime_artifact(&relative) && original.as_deref().is_none_or(runtime_artifact) {
            continue;
        }
        let mut normalized = format!("{}{}", &record[..record.len() - path.len()], relative);
        if let Some(original) = original {
            normalized.push('\0');
            normalized.push_str(&original);
        }
        let working = if changed {
            working_file(&absolute, &relative, untracked, &mut remaining)?
        } else {
            Value::Null
        };
        entries.push(json!({"record": normalized, "workingFile": working}));
    }
    entries.sort_by(|left, right| {
        left["record"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(right["record"].as_str().unwrap_or_default().encode_utf16())
    });
    Ok((
        head.ok_or_else(|| refuse("Git status did not report HEAD"))?,
        entries,
    ))
}

fn parse_entry<'a>(
    record: &'a str,
    records: &mut impl Iterator<Item = &'a str>,
) -> io::Result<(&'a str, bool, bool, Option<&'a str>)> {
    if let Some(path) = record.strip_prefix("? ") {
        return Ok((path, true, true, None));
    }
    let count = match record.as_bytes().first() {
        Some(b'1') => 9,
        Some(b'2') => 10,
        Some(b'u') => 11,
        _ => return Err(refuse("unsupported Git porcelain status record")),
    };
    let fields: Vec<_> = record.splitn(count, ' ').collect();
    if fields.len() != count || fields.iter().any(|field| field.is_empty()) || fields[1].len() != 2
    {
        return Err(refuse("invalid Git porcelain status record"));
    }
    if fields[2] != "N..." {
        return Err(refuse(
            "Git submodules are unsupported by the freshness seal",
        ));
    }
    let original = if count == 10 {
        Some(
            records
                .next()
                .filter(|path| !path.is_empty())
                .ok_or_else(|| refuse("rename record is missing its original path"))?,
        )
    } else {
        None
    };
    Ok((
        fields[count - 1],
        fields[1].as_bytes()[1] != b'.',
        false,
        original,
    ))
}

fn status_path(root: &Path, git_root: &Path, path: &str) -> io::Result<(String, PathBuf)> {
    if path.is_empty()
        || path.contains('\0')
        || cfg!(windows) && path.contains('\\')
        || path.split('/').any(|part| {
            matches!(part, "" | "." | ".." | ".git") || cfg!(windows) && part.contains(':')
        })
    {
        return Err(refuse(
            "working path escapes the repository root or is unsupported",
        ));
    }
    let from_git = git_root.join(path);
    let absolute = if from_git.starts_with(root) {
        from_git
    } else {
        root.join(path)
    };
    let relative = absolute
        .strip_prefix(root)
        .map_err(invalid)?
        .to_str()
        .ok_or_else(|| refuse("non-UTF-8 working path"))?
        .replace('\\', "/");
    Ok((relative, absolute))
}

fn runtime_artifact(path: &str) -> bool {
    matches!(
        path,
        ".semctx/semctx.db"
            | ".semctx/semctx.db-shm"
            | ".semctx/semctx.db-wal"
            | ".semctx/semctx.db-journal"
    )
}

fn working_file(
    absolute: &Path,
    path: &str,
    untracked: bool,
    remaining: &mut u64,
) -> io::Result<Value> {
    let metadata = match fs::symlink_metadata(absolute) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(json!({"path":path,"kind":"missing"}));
        }
        Err(error) => return Err(error),
    };
    if metadata.is_symlink() {
        if untracked {
            return Err(refuse(
                "untracked symlinks are unsupported by the freshness seal",
            ));
        }
        match fs::metadata(absolute) {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(refuse(
                    "dangling tracked symlinks are unsupported by the freshness seal",
                ));
            }
            Err(error) => return Err(error),
        }
        let target = fs::read_link(absolute)?;
        return Ok(
            json!({"path":path,"kind":"symlink","target":target.to_str().ok_or_else(|| refuse("non-UTF-8 symlink target"))?}),
        );
    }
    if !metadata.is_file() || reparse_point(&metadata) {
        return Err(refuse(
            "non-file working entries are unsupported by the freshness seal",
        ));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32,
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file: File = options.open(absolute)?;
    let held = file.metadata()?;
    if !held.is_file() || reparse_point(&held) {
        return Err(refuse("working file changed during Git capture"));
    }
    let mut bytes = Vec::new();
    file.take(remaining.saturating_add(1))
        .read_to_end(&mut bytes)?;
    *remaining = remaining.checked_sub(bytes.len() as u64).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::FileTooLarge,
            "working files exceed the Git capture limit",
        )
    })?;
    Ok(
        json!({"path":path,"kind":"file","mode":file_mode(&held),"contentHash":hash_bytes("working-file-content", &bytes)}),
    )
}

fn file_mode(metadata: &Metadata) -> &'static str {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 != 0 {
            return "100755";
        }
    }
    let _ = metadata;
    "100644"
}

fn reparse_point(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

fn refuse(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn retains_the_existing_working_diff_identities() {
        for line in include_str!("../tests/fixtures/working-diff.jsonl").lines() {
            let case: Value = serde_json::from_str(line).unwrap();
            let root = tempfile::tempdir().unwrap();
            for (path, content) in case["input"]["files"].as_object().unwrap() {
                let path = root.path().join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, content.as_str().unwrap()).unwrap();
            }
            let (head, entries) = status_entries(
                root.path(),
                root.path(),
                case["input"]["status"].as_str().unwrap(),
                None,
            )
            .unwrap();
            assert_eq!(
                json!(head),
                case["expected"]["headCommit"],
                "{}",
                case["name"]
            );
            assert_eq!(
                domain_hash("working-diff", &json!({"entries":entries})).unwrap(),
                case["expected"]["workingDiffHash"],
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    fn refuses_incomplete_unknown_submodule_and_escaping_status_records() {
        let root = tempfile::tempdir().unwrap();
        let head = format!("# branch.oid {}\0# branch.head main\0", "a".repeat(40));
        let record = format!("1 .M N... 100644 100644 100644 {0} {0} ", "b".repeat(40));
        for input in [
            String::new(),
            head.trim_end_matches('\0').to_owned(),
            "# branch.head main\0".into(),
            "# branch.oid invalid\0".into(),
            format!("{head}{head}"),
            format!("{head}! ignored\0"),
            format!("{head}1 incomplete\0"),
            format!("{head}{}source.ts\0", record.replace("N...", "S.M.")),
            format!(
                "{head}2 R. N... 100644 100644 100644 {0} {0} R100 target.ts\0",
                "b".repeat(40)
            ),
            format!("{head}{record}../escape\0"),
            format!("{head}{record}/absolute\0"),
            format!("{head}{record}.git/HEAD\0"),
        ] {
            assert!(
                status_entries(root.path(), root.path(), &input, None).is_err(),
                "{input:?}"
            );
        }
    }

    #[test]
    fn refuses_aggregate_file_bytes_over_budget_and_accepts_the_exact_limit() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.ts");
        fs::write(&path, "four").unwrap();
        let mut budget = 5;
        assert_eq!(
            working_file(&path, "source.ts", true, &mut budget).unwrap()["kind"],
            "file"
        );
        assert_eq!(budget, 1);
        assert_eq!(
            working_file(&path, "source.ts", true, &mut budget)
                .unwrap_err()
                .kind(),
            io::ErrorKind::FileTooLarge
        );
        let mut budget = 4;
        assert!(working_file(&path, "source.ts", true, &mut budget).is_ok());
        assert_eq!(budget, 0);
        fs::write(&path, "").unwrap();
        assert!(working_file(&path, "source.ts", true, &mut budget).is_ok());
    }

    #[test]
    fn attribute_inventory_preserves_spaces_and_refuses_a_late_conversion() {
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(root.path())
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}");
        };
        git(&["init", "-q"]);
        for n in 0..65 {
            fs::write(
                root.path().join(format!("test file {n:02}.ts")),
                "export {};\n",
            )
            .unwrap();
        }
        git(&["add", "--", "."]);
        fs::write(root.path().join(".gitattributes"), "*.ts text eol=lf\n").unwrap();
        super::require_ordinary_attributes(root.path()).unwrap();
        fs::write(root.path().join(".gitattributes"), "*64.ts ident\n").unwrap();
        let error = super::require_ordinary_attributes(root.path()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported Git conversion attributes")
        );
    }

    #[test]
    fn clean_capture_does_not_refresh_the_git_index_after_a_file_is_restored() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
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
        git(&["config", "diff.autoRefreshIndex", "true"]);
        let source = root.join("001.sql");
        let sql = "CREATE TABLE account (id INTEGER PRIMARY KEY);\n";
        fs::write(&source, sql).unwrap();
        git(&["add", "--", "001.sql"]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "base",
        ]);
        let expected = capture_index_git_state(root).unwrap();
        let index = root.join(".git/index");
        let before = fs::read(&index).unwrap();
        fs::write(&source, "-- modified\n").unwrap();
        assert!(
            !capture_index_git_state(root)
                .unwrap()
                .tracked_patch
                .is_empty()
        );
        fs::write(&source, sql).unwrap();
        fs::File::options()
            .write(true)
            .open(source)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(12_345))
            .unwrap();
        assert!(capture_index_git_state(root).unwrap() == expected);
        assert!(
            fs::read(index).unwrap() == before,
            "Git index bytes changed during capture"
        );
    }

    #[test]
    fn dirty_capture_survives_autocrlf_conversion_warnings() {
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
        fs::write(
            root.path().join("greeting.ts"),
            "export const greeting = 1;\n",
        )
        .unwrap();
        git(&["add", "--", "greeting.ts"]);
        git(&["commit", "-qm", "base"]);
        fs::write(
            root.path().join("greeting.ts"),
            "export const greeting = 2;\n",
        )
        .unwrap();
        let state = capture_index_git_state(root.path()).unwrap();
        assert_eq!(state.head_commit.unwrap().len(), 40);
        assert!(!state.tracked_patch.is_empty());
    }
}
