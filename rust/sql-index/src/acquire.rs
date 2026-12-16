use crate::facts::{IndexedLanguage, Refusal, discover, legacy_excluded_path};
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use semctx_git_observation::{require_no_replacement_refs, stderr_is_only_crlf_conversion_warning};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::Path;

const LIMIT: u64 = 1024 * 1024;
const MAX_SQL_SOURCES: usize = 24;
const MAX_EXTENDED_SQL_CANDIDATES: usize = 128;
const MAX_EXTENDED_SQL_ENTRIES: usize = 256;
const STATUS: &[&str] = &[
    "--no-optional-locks",
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
    "--untracked-files=all",
    "--ignore-submodules=none",
    "--",
    ".",
];
const DIFF: &[&str] = &[
    "-c",
    "diff.autoRefreshIndex=false",
    "--no-optional-locks",
    "diff",
    "--binary",
    "--full-index",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "HEAD",
    "--",
    ".",
];

fn accepts_git_diagnostics(args: &[&str], stdout: &[u8], stderr: &[u8]) -> bool {
    // Restoring the original LF bytes can leave a stale stat cache. With
    // autocrlf enabled, Git then warns even though the full patch is empty.
    // Keep conversion filters and both observations of the working tree.
    stderr.is_empty()
        || (args == DIFF && stdout.is_empty() && stderr_is_only_crlf_conversion_warning(stderr))
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, io::Error> {
    let git_args: Vec<_> = ["-c", "core.fsmonitor=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let output = semctx_git_observation::git_object_output(root, &git_args, LIMIT as usize + 1)?;
    if output.status.success() && accepts_git_diagnostics(args, &output.stdout, &output.stderr) {
        Ok(output.stdout)
    } else {
        Err(io::Error::other("Git observation refused"))
    }
}

pub(crate) fn read_ordinary_markdown_base(
    root: &Path,
    path: &str,
    object: &str,
) -> Option<Vec<u8>> {
    let bytes =
        semctx_git_observation::read_local_git_blob(root, object, LIMIT as usize + 1).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    let source = std::str::from_utf8(&bytes).ok()?;
    let canonical_root = root.canonicalize().ok()?;
    let name = canonical_root.file_name()?.to_str()?;
    let repository_id = format!("repo:{}", crate::identity::slugify(name));
    crate::facts::ordinary_document_facts(path, source, &repository_id, 1).ok()?;
    Some(bytes)
}

pub(crate) fn read_markdown_relation_base(root: &Path, object: &str) -> Option<Vec<u8>> {
    let bytes =
        semctx_git_observation::read_local_git_blob(root, object, LIMIT as usize + 1).ok()?;
    std::str::from_utf8(&bytes).ok()?;
    Some(bytes)
}

fn read(root: &Path, path: &str) -> Result<String, io::Error> {
    let path = root.join(path);
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::other("expected regular file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT as usize {
        return Err(io::Error::other("file exceeded capture limit"));
    }
    String::from_utf8(bytes).map_err(io::Error::other)
}

fn language(path: &str) -> &str {
    let extension = path.rsplit_once('.').map(|(_, suffix)| suffix);
    match extension {
        Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
        Some("py") => "python",
        Some("rs") => "rust",
        _ => "unknown",
    }
}

enum CaptureMode<'a> {
    Ordinary,
    #[cfg(all(windows, target_arch = "x86_64"))]
    UnstagedSqlReconciliation(&'a str),
    #[cfg(all(windows, target_arch = "x86_64"))]
    RestoredSqlReconciliation(&'a str),
    LegacyExcludedPythonEdit,
    SqlV2First,
    SqlV2TrackedEdit(&'a str),
    MarkdownRelationsRead,
    StagedSqlReconciliation(&'a str),
    SetupBefore(&'a str),
    SetupAfter,
}

pub fn capture(root: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    capture_with(root, CaptureMode::Ordinary)
}

pub fn capture_staged_sql_reconciliation(
    root: &Path,
    path: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    capture_with(root, CaptureMode::StagedSqlReconciliation(path))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub fn capture_unstaged_sql_reconciliation(
    root: &Path,
    path: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    capture_with(root, CaptureMode::UnstagedSqlReconciliation(path))
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub fn capture_restored_sql_reconciliation(
    root: &Path,
    path: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    capture_with(root, CaptureMode::RestoredSqlReconciliation(path))
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
#[derive(Debug, PartialEq, Eq)]
pub enum SqlReconciliationDiff {
    Clean,
    CheckoutWarning(Vec<String>),
    Modified(Vec<u8>),
}

// Keep Git's configured filters. The caller checks the raw worktree blob,
// the committed preimage and a second observation before accepting the edit.
#[cfg(all(windows, target_arch = "x86_64"))]
pub fn sql_reconciliation_diff(
    root: &Path,
    path: &str,
    head: &str,
) -> io::Result<SqlReconciliationDiff> {
    if head != "HEAD"
        && (!matches!(head.len(), 40 | 64)
            || !head.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    {
        return Err(io::Error::other("invalid SQL reconciliation head"));
    }
    let args = DIFF
        .iter()
        .map(|arg| if *arg == "HEAD" { head } else { *arg })
        .collect::<Vec<_>>();
    let out = semctx_git_observation::git_object_output(root, &args, LIMIT as usize)?;
    classify_sql_diff(path, out.status.success(), out.stdout, &out.stderr)
        .ok_or_else(|| io::Error::other("unsupported SQL reconciliation diff"))
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn classify_sql_diff(
    path: &str,
    success: bool,
    patch: Vec<u8>,
    diagnostic: &[u8],
) -> Option<SqlReconciliationDiff> {
    if !success
        || !path.ends_with(".sql")
        || !path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
        || patch.contains(&b'\r')
    {
        return None;
    }
    if patch.is_empty() && diagnostic.is_empty() {
        return Some(SqlReconciliationDiff::Clean);
    }
    if patch.is_empty() {
        let warned = parse_lf_checkout_warnings(diagnostic)?;
        return Some(SqlReconciliationDiff::CheckoutWarning(warned));
    }
    let warning = format!(
        "warning: in the working copy of '{path}', LF will be replaced by CRLF the next time Git touches it"
    );
    if !diagnostic.is_empty()
        && diagnostic
            .strip_suffix(b"\r\n")
            .or_else(|| diagnostic.strip_suffix(b"\n"))
            != Some(warning.as_bytes())
    {
        return None;
    }
    if !patch.starts_with(format!("diff --git a/{path} b/{path}\n").as_bytes())
        || patch
            .split(|b| *b == b'\n')
            .skip(1)
            .any(|line| line.starts_with(b"diff --git "))
    {
        return None;
    }
    Some(SqlReconciliationDiff::Modified(patch))
}

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
fn parse_lf_checkout_warnings(diagnostic: &[u8]) -> Option<Vec<String>> {
    const PREFIX: &str = "warning: in the working copy of '";
    const SUFFIX: &str = "', LF will be replaced by CRLF the next time Git touches it";
    const MAX_WARNED_PATHS: usize = 64;

    let text = std::str::from_utf8(diagnostic).ok()?;
    let trimmed = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))?;
    let mut paths = Vec::new();
    for raw_line in trimmed.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let warned = line.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
        if warned.is_empty()
            || !warned.split('/').all(|part| {
                !matches!(part, "" | "." | "..")
                    && part.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b' ')
                    })
            })
            || paths.iter().any(|existing| existing == warned)
            || paths.len() >= MAX_WARNED_PATHS
        {
            return None;
        }
        paths.push(warned.to_owned());
    }
    (!paths.is_empty()).then_some(paths)
}

#[test]
fn sql_edit_accepts_only_the_named_lf_warning_on_a_successful_patch() {
    let path = "migrations/001.sql";
    let diff = b"diff --git a/migrations/001.sql b/migrations/001.sql\n@@ -1 +1 @@\n-old\n+new\n";
    let warning = "warning: in the working copy of 'migrations/001.sql', LF will be replaced by CRLF the next time Git touches it\n";
    let other_warning = "warning: in the working copy of '.semctx/semantic/capacity.sem', LF will be replaced by CRLF the next time Git touches it\n";
    use SqlReconciliationDiff::{CheckoutWarning, Clean, Modified};
    let read = |bytes: &[u8], message: &str| {
        classify_sql_diff(path, true, bytes.to_vec(), message.as_bytes())
    };
    assert_eq!(read(b"", ""), Some(Clean));
    assert_eq!(
        read(b"", warning),
        Some(CheckoutWarning(vec![path.to_owned()]))
    );
    assert_eq!(
        read(b"", &format!("{other_warning}{warning}")),
        Some(CheckoutWarning(vec![
            ".semctx/semantic/capacity.sem".to_owned(),
            path.to_owned(),
        ]))
    );
    for message in ["", warning, &warning.replace('\n', "\r\n")] {
        assert_eq!(read(diff, message), Some(Modified(diff.to_vec())));
    }
    for message in [
        warning.replace("001.sql", "002.sql"),
        format!("{other_warning}{warning}"),
        format!("{warning}other diagnostic\n"),
        warning.repeat(2),
        warning.replace("LF will be replaced by CRLF", "CRLF will be replaced by LF"),
    ] {
        assert!(read(diff, &message).is_none());
    }
    for message in [
        format!("{warning}other diagnostic\n"),
        warning.repeat(2),
        warning.replace("LF will be replaced by CRLF", "CRLF will be replaced by LF"),
        warning.replace("migrations/001.sql", "../001.sql"),
        warning.replace("migrations/001.sql", "C:/001.sql"),
    ] {
        assert!(read(b"", &message).is_none());
    }
    assert!(classify_sql_diff(path, false, diff.to_vec(), warning.as_bytes()).is_none());
    assert!(classify_sql_diff(path, false, Vec::new(), warning.as_bytes()).is_none());
    assert!(classify_sql_diff("other.sql", true, diff.to_vec(), b"").is_none());
    let converted =
        b"diff --git a/migrations/001.sql b/migrations/001.sql\n@@ -1 +1 @@\n-old\n+new\r\n";
    assert!(read(converted, warning).is_none());
    assert!(read(b"unexpected non-empty patch", warning).is_none());
    assert!(read(&diff.repeat(2), warning).is_none());
}

pub fn capture_legacy_excluded_python_edit(
    root: &Path,
) -> Result<Value, Box<dyn std::error::Error>> {
    capture_with(root, CaptureMode::LegacyExcludedPythonEdit)
}

pub fn capture_sql_v2_first(root: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    capture_with(root, CaptureMode::SqlV2First)
}

pub fn reconstruct_sql_v2_preimage(
    root: &Path,
    edited: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    if !safe_sql_v2_path(edited) || !edited.ends_with(".sql") {
        return Err("unsupported SQL v2 tracked edit".into());
    }
    capture_with(root, CaptureMode::SqlV2TrackedEdit(edited))
}

pub fn capture_markdown_relations_for_verify(
    root: &Path,
) -> Result<Value, Box<dyn std::error::Error>> {
    capture_with(root, CaptureMode::MarkdownRelationsRead)
}

pub(crate) fn capture_for_setup(
    root: &Path,
    expected_policy: Option<&str>,
) -> Result<Value, Box<dyn std::error::Error>> {
    capture_with(
        root,
        expected_policy.map_or(CaptureMode::SetupAfter, CaptureMode::SetupBefore),
    )
}

pub(crate) fn require_worktree_identity(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    require_no_replacement_refs(root)?;
    let git_root = git(root, &["rev-parse", "--show-toplevel"])?;
    let common = git(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    if Path::new(std::str::from_utf8(&git_root)?.trim_end()).canonicalize()?
        != root.canonicalize()?
        || Path::new(std::str::from_utf8(&common)?.trim_end()).canonicalize()?
            != root.join(".git").canonicalize()?
    {
        return Err("expected Git worktree rooted at the requested directory".into());
    }
    Ok(())
}

fn capture_with(root: &Path, mode: CaptureMode<'_>) -> Result<Value, Box<dyn std::error::Error>> {
    if !root.symlink_metadata()?.is_dir() {
        return Err("unsupported repository root".into());
    }
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let root = root.as_path();
    if !root.join(".git").symlink_metadata()?.is_dir() {
        return Err("expected ordinary worktree".into());
    }
    if matches!(mode, CaptureMode::SetupBefore(_)) {
        for path in [".semctx", ".gitmodules"] {
            if !root
                .join(path)
                .symlink_metadata()
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            {
                return Err("setup requires an ordinary uninitialized worktree".into());
            }
        }
        if read(root, ".gitignore")? != ".semctx/\n" {
            return Err("setup requires the original workspace ignore rule".into());
        }
    } else {
        if !root.join(".semctx").symlink_metadata()?.is_dir() {
            return Err("expected ordinary initialized worktree".into());
        }
        match root.join(".semctx/context-packs").symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            _ => return Err("unsupported context packs workspace entry".into()),
        }
    }
    require_worktree_identity(root)?;
    let captured = match mode {
        CaptureMode::SetupBefore(policy) => {
            let default = include_str!("../../../packages/core/src/config-defaults-v1.json");
            if serde_json::from_str::<Value>(policy)? != serde_json::from_str::<Value>(default)? {
                return Err("setup requires the default configuration".into());
            }
            policy.to_owned()
        }
        _ => read(root, ".semctx/config.json")?,
    };
    let edited = match mode {
        CaptureMode::SqlV2TrackedEdit(path) => Some(path),
        _ => None,
    };
    let sql_v2 = matches!(mode, CaptureMode::SqlV2First) || edited.is_some();
    let config = if sql_v2 {
        project_sql_v2_config(root, &captured)?
    } else {
        project_workspace_config(root, &captured)?
    };
    let git_status = git(root, STATUS)?;
    #[cfg(all(windows, target_arch = "x86_64"))]
    let read_patch = || match mode {
        CaptureMode::UnstagedSqlReconciliation(path) => {
            match sql_reconciliation_diff(root, path, "HEAD")? {
                SqlReconciliationDiff::Modified(patch) => Ok(patch),
                _ => Err(io::Error::other("expected an unstaged SQL edit")),
            }
        }
        CaptureMode::RestoredSqlReconciliation(path) => {
            match sql_reconciliation_diff(root, path, "HEAD")? {
                SqlReconciliationDiff::CheckoutWarning(_) => Ok(Vec::new()),
                _ => Err(io::Error::other("restored SQL checkout changed")),
            }
        }
        _ => git(root, DIFF),
    };
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let read_patch = || git(root, DIFF);
    let tracked_patch = read_patch()?;
    match mode {
        #[cfg(all(windows, target_arch = "x86_64"))]
        CaptureMode::UnstagedSqlReconciliation(_) => {
            semctx_index_publication::observe_publication_git(root, &git_status, &tracked_patch)
                .map_err(|_| "unsupported SQL reconciliation observation")?;
        }
        CaptureMode::LegacyExcludedPythonEdit => {
            semctx_index_publication::observe_legacy_excluded_python_edit(
                root,
                &git_status,
                &tracked_patch,
            )
            .map_err(|_| "unsupported excluded Python edit")?;
        }
        CaptureMode::SqlV2TrackedEdit(path) => {
            sql_v2_preimage_status(&git_status, path)?;
            semctx_index_publication::observe_publication_git(root, &git_status, &tracked_patch)
                .map_err(|_| "unsupported SQL v2 Git patch")?;
        }
        CaptureMode::StagedSqlReconciliation(path) => {
            semctx_index_publication::observe_staged_sql_reconciliation_git(
                root,
                &git_status,
                &tracked_patch,
                path,
            )
            .map_err(|_| "unsupported staged SQL reconciliation observation")?;
        }
        CaptureMode::Ordinary | CaptureMode::MarkdownRelationsRead => {
            semctx_index_publication::observe_markdown_publication_git(
                root,
                &git_status,
                &tracked_patch,
                |path, object| match mode {
                    CaptureMode::MarkdownRelationsRead => read_markdown_relation_base(root, object),
                    _ => read_ordinary_markdown_base(root, path, object),
                },
            )
            .map_err(|_| "unsupported Git observation")?;
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        CaptureMode::RestoredSqlReconciliation(_) => {
            semctx_index_publication::observe_clean_status(&git_status)
                .map_err(|_| "expected a clean SQL checkout")?;
        }
        CaptureMode::SqlV2First | CaptureMode::SetupBefore(_) => {
            if !tracked_patch.is_empty()
                || semctx_index_publication::observe_clean_status(&git_status).is_err()
            {
                return Err("setup requires a clean initial Git worktree".into());
            }
        }
        CaptureMode::SetupAfter => {
            semctx_index_publication::observe_setup_publication_git(
                root,
                &git_status,
                &tracked_patch,
            )
            .map_err(|_| "unsupported generated setup changes")?;
        }
    }
    let (files, candidates, sql_head, edited_checkout) = if sql_v2 {
        let head = git(root, &["rev-parse", "--verify", "HEAD"])?;
        let head = std::str::from_utf8(&head)?.trim_end_matches(['\r', '\n']);
        if !matches!(head.len(), 40 | 64)
            || !head
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("unsupported SQL HEAD".into());
        }
        let (files, candidates, edited_checkout) =
            observe_sql_v2_files(root, &config, head, edited)?;
        (files, candidates, Some(head.to_owned()), edited_checkout)
    } else {
        let (files, candidates) = observe_files(root)?;
        (files, candidates, None, None)
    };
    require_no_replacement_refs(root)?;
    if git(root, STATUS)? != git_status || read_patch()? != tracked_patch {
        return Err("observation changed during capture".into());
    }
    let config_changed = match mode {
        CaptureMode::SetupBefore(_) => !root
            .join(".semctx")
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound),
        _ => read(root, ".semctx/config.json")? != captured,
    };
    if config_changed {
        return Err("observation changed during capture".into());
    }
    let analyzer: Value =
        serde_json::from_str(include_str!("../../../packages/ts-analyzer/package.json"))?;
    let repository_name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("unsupported root name")?;
    let mut result = json!({
        "config":config,"files":files,"candidates":candidates,
        "producer":{"identity":analyzer["name"],"version":analyzer["version"]},
        "dialectVersion":analyzer["dependencies"]["typescript"],
        "gitStatus":git_status,"trackedPatch":tracked_patch,"repositoryIdentity":format!("repo:{repository_name}")
    });
    if let Some(path) = edited {
        result["sqlV2EditedCheckout"] =
            json!(edited_checkout.ok_or("missing edited SQL checkout bytes")?);
        result["sqlV2TrackedEditStatus"] = result["gitStatus"].clone();
        result["sqlV2TrackedEditPatch"] = result["trackedPatch"].clone();
        result["gitStatus"] = json!(sql_v2_preimage_status(&git_status, path)?);
        result["trackedPatch"] = json!([]);
    }
    if let Some(head) = sql_head {
        result["sqlV2Head"] = json!(head);
        result["sqlV2RawConfig"] = json!(captured);
    }
    if matches!(mode, CaptureMode::LegacyExcludedPythonEdit) {
        result["legacyExcludedPythonEdit"] = json!(true);
        result["legacyExcludedPythonRawConfig"] = json!(captured);
    }
    Ok(result)
}

pub fn revalidate_ordinary_local(
    root: &Path,
    observed: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    if !root.symlink_metadata()?.is_dir()
        || !root.join(".git").symlink_metadata()?.is_dir()
        || !root.join(".semctx").symlink_metadata()?.is_dir()
    {
        return Err("unsupported local worktree".into());
    }
    match root.join(".semctx/context-packs").symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        _ => return Err("unsupported context packs workspace entry".into()),
    }
    require_empty_workspace_projection(root, root)?;
    let config = read_workspace_config(root)?;
    let (files, candidates) = observe_files(root)?;
    if config != observed["config"]
        || observed["files"].as_array() != Some(&files)
        || observed["candidates"].as_array() != Some(&candidates)
        || read_workspace_config(root)? != config
    {
        return Err("local workspace changed during capture".into());
    }
    Ok(())
}

fn project_workspace_config(
    root: &Path,
    captured: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let ConfigProjection::Parsed(config) = project_config(captured) else {
        return Err("unsupported configuration".into());
    };
    if config.version() != ConfigVersion::V1 {
        return Err("unsupported configuration version".into());
    }
    let mut config = config.into_json();
    if config["exclude"] != json!(["node_modules", "dist", ".semctx", ".git", "coverage"]) {
        return Err("unsupported exclusion policy".into());
    }
    config["repositoryRoot"] = json!(root.to_str().ok_or("repository root is not UTF-8")?);
    Ok(config)
}

pub(crate) fn read_workspace_config(root: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    project_workspace_config(root, &read(root, ".semctx/config.json")?)
}

pub(crate) fn require_empty_workspace_projection(root: &Path, directory: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        let relative = relative
            .to_str()
            .ok_or_else(|| io::Error::other("non-UTF-8 workspace path"))?;
        if ["node_modules", "dist", ".semctx", ".git", "coverage"]
            .iter()
            .any(|exclude| relative.contains(exclude))
            || relative
                .split(['/', '\\'])
                .any(|segment| matches!(segment, "build" | ".turbo" | ".next"))
        {
            continue;
        }
        let name = entry.file_name();
        let kind = entry.file_type()?;
        if matches!(name.to_str(), Some("package.json" | "pyproject.toml"))
            || kind.is_symlink()
            || kind.is_dir()
                && relative.split(['/', '\\']).count() == 2
                && (relative.starts_with("apps/")
                    || relative.starts_with("packages/")
                    || relative.starts_with("apps\\")
                    || relative.starts_with("packages\\"))
        {
            return Err(io::Error::other(
                "workspace projection requires the reference",
            ));
        }
        if kind.is_dir() {
            require_empty_workspace_projection(root, &path)?;
        }
    }
    Ok(())
}

pub(crate) fn observe_files(root: &Path) -> io::Result<(Vec<Value>, Vec<Value>)> {
    let mut paths = Vec::new();
    discover(root, root, &mut paths).map_err(|refusal| match refusal {
        Refusal::Unsupported | Refusal::Conflict(_) => {
            io::Error::other("unsupported discovery input")
        }
        Refusal::File(error) => error,
    })?;
    paths.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    project_legacy_files(&paths, |path| read(root, path))
}

pub fn project_legacy_head_sql_files(
    root: &Path,
    sources: BTreeMap<String, &str>,
) -> io::Result<(Vec<Value>, Vec<Value>)> {
    if sources.is_empty()
        || sources.len() > MAX_SQL_SOURCES
        || sources.iter().any(|(path, object)| {
            IndexedLanguage::for_path(path) != Some(IndexedLanguage::Sql)
                || !matches!(object.len(), 40 | 64)
                || !object
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
    {
        return Err(io::Error::other("unsupported legacy HEAD SQL sources"));
    }
    let paths = sources.keys().cloned().collect::<Vec<_>>();
    if paths.len() > 1 {
        let local = std::fs::read_dir(root)?
            .take(paths.len() + 4)
            .map(|entry| {
                let entry = entry?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| io::Error::other("invalid legacy SQL inventory name"))?;
                let kind = entry.file_type()?;
                Ok((name, kind))
            })
            .collect::<io::Result<BTreeMap<_, _>>>()?;
        if local.len() != paths.len() + 3
            || !local.get(".git").is_some_and(std::fs::FileType::is_dir)
            || !local.get(".semctx").is_some_and(std::fs::FileType::is_dir)
            || !local
                .get(".gitignore")
                .is_some_and(std::fs::FileType::is_file)
            || paths.iter().any(|path| {
                legacy_excluded_path(path)
                    || !local.get(path).is_some_and(std::fs::FileType::is_file)
            })
        {
            return Err(io::Error::other(
                "legacy SQL discovered inventory differs from HEAD",
            ));
        }
    }
    project_legacy_files(&paths, |path| {
        let bytes =
            semctx_git_observation::read_local_git_blob(root, sources[path], LIMIT as usize)?;
        String::from_utf8(bytes).map_err(io::Error::other)
    })
}

fn project_legacy_files(
    paths: &[String],
    mut read_source: impl FnMut(&str) -> io::Result<String>,
) -> io::Result<(Vec<Value>, Vec<Value>)> {
    let mut files = Vec::new();
    let mut candidates = Vec::new();
    for path in paths {
        if let Some(selected) = IndexedLanguage::for_path(path) {
            files.push(json!({"relPath": path, "role": selected.file_role(), "language": null, "content": read_source(path)?}));
            candidates.push(json!({"relPath": path, "language": selected.name(), "selectionDecision": "selected", "reason": "SELECTED"}));
        } else {
            candidates.push(json!({"relPath":path,"language":language(path),
                "selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":"LEGACY_UNSUPPORTED_EXTENSION"}));
        }
    }
    Ok((files, candidates))
}

pub fn project_sql_v2_config(
    root: &Path,
    captured: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let ConfigProjection::Parsed(projected) = project_config(captured) else {
        return Err("unsupported v2 SQL configuration".into());
    };
    let mut projected = projected.into_json();
    let mut expected: Value = serde_json::from_str(include_str!(
        "../../../packages/core/src/config-defaults-v1.json"
    ))?;
    expected["version"] = json!(2);
    expected["selectionMode"] = json!("globs-v1");
    expected["include"] = projected["include"].clone();
    expected["docsDirs"] = json!([]);
    expected["exclude"] = projected["exclude"].clone();
    expected["languages"] = json!({"typescript":"off","python":"off","markdown":"off","sql":"on"});

    let includes = projected["include"]
        .as_array()
        .ok_or("unsupported SQL include")?;
    let excludes = projected["exclude"]
        .as_array()
        .ok_or("unsupported SQL exclude")?;
    if projected != expected
        || serde_json::from_str::<Value>(captured)? != projected
        || includes.is_empty()
        || includes.len() > 16
        || excludes.len() > 16
        || !includes.iter().all(|pattern| {
            pattern.as_str().is_some_and(|pattern| {
                matches!(pattern, "migrations/**/*.sql" | "**/*.sql")
                    || (pattern.starts_with("migrations/")
                        && pattern.ends_with(".sql")
                        && safe_sql_v2_path(pattern))
            })
        })
        || !excludes
            .iter()
            .all(|pattern| pattern.as_str().is_some_and(safe_sql_v2_path))
    {
        return Err("unsupported v2 SQL configuration".into());
    }
    projected["repositoryRoot"] = json!(root.to_str().ok_or("repository root is not UTF-8")?);
    Ok(projected)
}

fn safe_sql_v2_path(path: &str) -> bool {
    path.split('/').all(|segment| {
        !matches!(segment, "" | "." | "..")
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    })
}

fn sql_v2_listing(
    root: &Path,
    dir: &Path,
    listing: &mut Vec<String>,
    depth: usize,
    extended: bool,
    remaining_entries: &mut usize,
) -> io::Result<()> {
    if depth > 12 {
        return Err(io::Error::other("SQL discovery depth exceeded"));
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const REPARSE_POINT_ATTRIBUTE: u32 = 0x400;
            if entry.metadata()?.file_attributes() & REPARSE_POINT_ATTRIBUTE != 0 {
                return Err(io::Error::other(
                    "SQL discovery refuses Windows reparse points",
                ));
            }
        }
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        let parts = relative
            .components()
            .map(|component| match component {
                std::path::Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| io::Error::other("unsupported SQL path"))?;
        let text = parts.join("/");
        if depth == 0 && kind.is_dir() && matches!(text.as_str(), ".git" | ".semctx") {
            continue;
        }
        if extended
            && (parts.last().is_some_and(|name| {
                name.eq_ignore_ascii_case("package.json")
                    || name.eq_ignore_ascii_case("pyproject.toml")
            }) || parts.first().is_some_and(|name| {
                name.eq_ignore_ascii_case("apps") || name.eq_ignore_ascii_case("packages")
            }))
        {
            return Err(io::Error::other(
                "unsupported SQL discovery workspace layout",
            ));
        }
        if extended {
            *remaining_entries = remaining_entries
                .checked_sub(1)
                .ok_or_else(|| io::Error::other("SQL discovery entry count exceeded"))?;
        }
        if !safe_sql_v2_path(&text)
            || text.split('/').any(|component| {
                matches!(
                    component,
                    ".git"
                        | ".semctx"
                        | "node_modules"
                        | "dist"
                        | "build"
                        | "coverage"
                        | ".turbo"
                        | ".next"
                ) || (!extended && component.starts_with('.'))
            })
        {
            return Err(io::Error::other("unsupported SQL source path"));
        }
        if kind.is_dir() {
            sql_v2_listing(root, &path, listing, depth + 1, extended, remaining_entries)?;
        } else if kind.is_file() {
            listing.push(text);
            if listing.len()
                > if extended {
                    MAX_EXTENDED_SQL_CANDIDATES
                } else {
                    MAX_SQL_SOURCES
                }
            {
                return Err(io::Error::other("SQL discovery path count exceeded"));
            }
        } else {
            return Err(io::Error::other("SQL discovery expected regular files"));
        }
    }
    Ok(())
}

#[cfg(any(unix, windows))]
pub fn revalidate_sql_v2_local_inventory(root: &Path, observed: &Value) -> io::Result<()> {
    let mut listing = Vec::new();
    let extended = cfg!(all(unix, feature = "extended-clean-v2-discovery"));
    let mut entry_budget = MAX_EXTENDED_SQL_ENTRIES;
    sql_v2_listing(root, root, &mut listing, 0, extended, &mut entry_budget)?;
    listing.sort_unstable();
    let mut observed = observed["candidates"]
        .as_array()
        .ok_or_else(|| io::Error::other("missing SQL v2 discovery inventory"))?
        .iter()
        .map(|candidate| candidate["relPath"].as_str())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| io::Error::other("invalid SQL v2 discovery inventory"))?;
    observed.sort_unstable();
    if listing.iter().map(String::as_str).ne(observed) {
        return Err(io::Error::other(if cfg!(windows) {
            "Windows SQL v2 local inventory changed"
        } else {
            "SQL v2 local inventory changed"
        }));
    }
    Ok(())
}

fn sql_v2_preimage_status(
    status: &[u8],
    path: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let text = std::str::from_utf8(status)?;
    let fields = text.strip_suffix('\0').ok_or("invalid SQL v2 status")?;
    let (branch, record) = fields
        .rsplit_once('\0')
        .ok_or("missing SQL v2 tracked edit")?;
    if !record.starts_with("1 .M N... 100644 100644 100644 ")
        || record.rsplit_once(' ').map(|(_, file)| file) != Some(path)
    {
        return Err("expected one unstaged regular SQL modification".into());
    }
    let status = format!("{branch}\0").into_bytes();
    semctx_index_publication::observe_clean_status(&status)
        .map_err(|_| "unsupported SQL v2 preimage status")?;
    Ok(status)
}

fn observe_sql_v2_files(
    root: &Path,
    config: &Value,
    head: &str,
    edited: Option<&str>,
) -> io::Result<(Vec<Value>, Vec<Value>, Option<String>)> {
    let tree = git(root, &["ls-tree", "-r", "-z", "--full-tree", head, "--"])?;
    let tree = std::str::from_utf8(&tree).map_err(io::Error::other)?;
    let mut blobs = std::collections::BTreeMap::new();
    for entry in tree.trim_end_matches('\0').split('\0') {
        let Some((info, path)) = entry.split_once('\t') else {
            return Err(io::Error::other("invalid SQL tree entry"));
        };
        let Some(object) = info
            .strip_prefix("100644 blob ")
            .or_else(|| info.strip_prefix("100755 blob "))
        else {
            return Err(io::Error::other("unsupported SQL tree entry"));
        };
        if !safe_sql_v2_path(path) || blobs.insert(path, object).is_some() {
            return Err(io::Error::other("unsupported SQL tree paths"));
        }
    }
    let paths = git(root, &["ls-files", "-z", "--cached"])?;
    let paths = std::str::from_utf8(&paths).map_err(io::Error::other)?;
    let mut tracked = paths.trim_end_matches('\0').split('\0').collect::<Vec<_>>();
    tracked.sort_unstable();
    let mut listing = Vec::new();
    let extended = cfg!(all(unix, feature = "extended-clean-v2-discovery"));
    let mut entry_budget = MAX_EXTENDED_SQL_ENTRIES;
    sql_v2_listing(root, root, &mut listing, 0, extended, &mut entry_budget)?;
    listing.sort_unstable();
    if listing.iter().map(String::as_str).ne(tracked)
        || listing.iter().map(String::as_str).ne(blobs.keys().copied())
    {
        return Err(io::Error::other(
            "SQL discovery paths must match the tracked inventory",
        ));
    }
    let include: Vec<String> =
        serde_json::from_value(config["include"].clone()).map_err(io::Error::other)?;
    let exclude: Vec<String> =
        serde_json::from_value(config["exclude"].clone()).map_err(io::Error::other)?;
    let mut files = Vec::new();
    let mut candidates = Vec::new();
    let mut edited_checkout = None;
    for path in listing {
        let matches = |pattern: &str| match pattern {
            "**/*.sql" => path.ends_with(".sql"),
            "migrations/**/*.sql" => path.starts_with("migrations/") && path.ends_with(".sql"),
            _ => path == pattern,
        };
        let included = include.iter().any(|pattern| matches(pattern));
        let excluded = exclude.iter().any(|pattern| matches(pattern));
        match IndexedLanguage::for_path(&path) {
            Some(IndexedLanguage::Sql)
                if included
                    && !excluded
                    && (path.starts_with("migrations/") || extended)
                    && !path.split('/').any(|part| part.starts_with('.')) =>
            {
                if files.len() == MAX_SQL_SOURCES {
                    return Err(io::Error::other("SQL selected source count exceeded"));
                }
                let checkout = read(root, &path)?;
                let blob = semctx_git_observation::read_local_git_blob(
                    root,
                    blobs[path.as_str()],
                    LIMIT as usize + 1,
                )?;
                let edited_source = edited == Some(path.as_str());
                let differs = blob != checkout.as_bytes();
                if blob.len() > LIMIT as usize || differs != edited_source {
                    return Err(io::Error::other(
                        "SQL source disagrees with immutable Git blob",
                    ));
                }
                if edited_source {
                    edited_checkout = Some(checkout);
                }
                let content = String::from_utf8(blob).map_err(io::Error::other)?;
                files.push(
                    json!({"relPath":path,"language":"sql","role":"migration","content":content}),
                );
                candidates.push(json!({"relPath":path,"language":"sql","selectionDecision":"selected","reason":"SELECTED"}));
            }
            Some(IndexedLanguage::Markdown) if !included || excluded => {
                let reason = if excluded {
                    "EXCLUDE_MATCH"
                } else {
                    "INCLUDE_MISS"
                };
                candidates.push(json!({"relPath":path,"language":"markdown","selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":reason}));
            }
            None if extended
                && (!included || excluded)
                && language(&path) == "unknown"
                && !matches!(
                    path.rsplit_once('.').map(|(_, extension)| extension),
                    Some("ts" | "tsx" | "mts" | "cts")
                ) =>
            {
                let reason = if excluded {
                    "EXCLUDE_MATCH"
                } else {
                    "INCLUDE_MISS"
                };
                candidates.push(json!({"relPath":path,"language":"unknown","selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":reason}));
            }
            _ => return Err(io::Error::other("unsupported SQL discovery candidate")),
        }
    }
    if edited.is_some() && edited_checkout.is_none() {
        return Err(io::Error::other("edited SQL path was not selected"));
    }
    if files.is_empty() {
        return Err(io::Error::other("no selected SQL migrations"));
    }
    Ok((files, candidates, edited_checkout))
}

#[cfg(test)]
mod tests {
    use super::{DIFF, STATUS, accepts_git_diagnostics};

    #[test]
    fn only_empty_full_diffs_may_carry_checkout_warnings() {
        let warning = "warning: in the working copy of '001.sql', LF will be replaced by CRLF the next time Git touches it\n";
        assert!(accepts_git_diagnostics(DIFF, b"", warning.as_bytes()));
        assert!(accepts_git_diagnostics(
            DIFF,
            b"",
            warning.repeat(2).as_bytes()
        ));
        assert!(accepts_git_diagnostics(DIFF, b"patch", b""));
        assert!(!accepts_git_diagnostics(DIFF, b"patch", warning.as_bytes()));
        assert!(!accepts_git_diagnostics(STATUS, b"", warning.as_bytes()));
        assert!(!accepts_git_diagnostics(&["diff"], b"", warning.as_bytes()));
        for other in [
            format!("{warning}fatal: unreadable object\n"),
            format!("unrelated warning\n{warning}"),
            warning.replace("001.sql", ""),
            warning.replace("CRLF", "LF"),
        ] {
            assert!(!accepts_git_diagnostics(DIFF, b"", other.as_bytes()));
        }
        assert!(!accepts_git_diagnostics(DIFF, b"", b"\xff"));
    }
}
