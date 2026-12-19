use crate::{
    anchored_local_read::{RetainedInput, read_git_index},
    index_record::validate_sql_v2_generation,
    index_v2_shared::canonical_recorded_time,
};
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use semctx_git_observation::{git_object_output, read_local_git_blob};
use semctx_index_snapshot::read_immutable_checkpointed_index;
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_verification_state_native::{
    capture_baseline, capture_mixed_git_observation, capture_restored_worktree_git_observation,
    capture_staged_git_observation, reconstruct_checked_out_clean_git_state,
    verification_state_bytes,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, error::Error, ffi::OsStr, path::Path};

const DEFAULT_CONFIG: &str = include_str!("../../../../packages/core/src/config-defaults-v1.json");
const ANALYZER: &str = include_str!("../../../../packages/ts-analyzer/package.json");
const CONFIG: &str = "config.json";
const WORKING_DIFF_UNKNOWN: &str = "Could not confirm index binding (STALE: WORKING_DIFF_MISMATCH); impact is reported without a freshness proof.";

pub(super) fn run(args: &semctx_cli_args::ParsedArgs<'_>) -> Option<super::Outcome> {
    use semctx_cli_args::FlagValue;

    if args.positionals() != ["verify", "diff"]
        || !args.duplicate_flags().is_empty()
        || !args.flag_bool("staged")
        || args.flags().iter().any(|(name, value)| match *name {
            "root" | "format" | "fail-on" => args.flag_string(name).is_none(),
            "json" | "strict" | "staged" | "staged-sql-v1-preview" => *value != FlagValue::Present,
            _ => true,
        })
    {
        return None;
    }
    let (format, fail_on) = super::format_and_failure_threshold(args)?;
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if args.flags().iter().all(|(name, _)| *name != "root") => Path::new("."),
        _ => return None,
    };
    let anchor = FirstIndexWorkspace::from_root(root).ok()?;
    let version = crate::index_v2_shared::tool_version()?;
    let source = if args.flag_bool("staged-sql-v1-preview") {
        StagedSource::Changed
    } else {
        StagedSource::Ordinary
    };
    let verification = match observe(&anchor, &version, source, || Ok(())) {
        Ok(verification) => verification,
        Err(error) if error.is::<ModeOnly>() => return Some(super::Outcome::StagedSqlModeOnly),
        Err(_) => return None,
    };
    let verdict = verification.report["verdict"].as_str()?;
    let (stdout, stderr) = match format {
        super::Format::Json => (
            serde_json::to_string_pretty(&verification.report).ok()?,
            None,
        ),
        super::Format::Github => (
            super::render_github_source(&verification.report, "staged changes")?,
            None,
        ),
        super::Format::Text => super::render_text_source(
            &verification.report,
            verification.impacted_nodes,
            crate::index_v2_shared::color_enabled(),
            "staged changes",
        )?,
    };
    Some(super::Outcome::Report {
        stdout,
        stderr,
        recorded_line: None,
        exit: super::verification_exit(verdict, fail_on),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StagedSource {
    Ordinary,
    Changed,
    MixedWorkingTree,
}

#[derive(Debug)]
struct ModeOnly;

impl std::fmt::Display for ModeOnly {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("staged SQL executable mode changed without file headers")
    }
}

impl Error for ModeOnly {}

fn observe(
    anchor: &FirstIndexWorkspace,
    tool_version: &str,
    source: StagedSource,
    before_final_observation: impl FnOnce() -> std::io::Result<()>,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn Error>> {
    if std::env::vars_os().any(|(name, _)| {
        matches!(
            name.to_string_lossy().to_ascii_uppercase().as_str(),
            "GIT_INDEX_FILE"
                | "GIT_DIR"
                | "GIT_WORK_TREE"
                | "GIT_COMMON_DIR"
                | "GIT_OBJECT_DIRECTORY"
                | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
        )
    }) {
        return Err("unsupported alternate staged SQL Git inputs".into());
    }
    let root = anchor.root_path();
    let index = read_git_index(root)?;
    let config_file = RetainedInput::open(anchor.current_workspace()?, OsStr::new(CONFIG))?;
    let config = projected_config(root, &config_file.bytes)?;
    let prior = capture_baseline(root)?;
    let git = capture_staged_sql_diff(root)?;
    if source == StagedSource::MixedWorkingTree
        && (git.unstaged_path.is_none() || git.staged_patch == git.working_patch)
    {
        return Err("expected differing staged and working SQL content".into());
    }
    let restored = git.unstaged_path.is_some() && git.working_patch.is_empty();
    if restored && source != StagedSource::MixedWorkingTree {
        return Err("restored SQL worktree is outside staged verification scope".into());
    }
    let clean = git.state["headTreeHash"] == git.state["indexStateHash"]
        && git.staged_patch.is_empty()
        && git.working_patch.is_empty()
        && git.unstaged_path.is_none();
    let head = git.state["headCommit"]
        .as_str()
        .ok_or("missing staged SQL head")?
        .to_owned();
    let (paths, capture) = select_head_sql(root, &head, config.clone())?;
    let mode_only = matches!(paths.as_slice(), [path]
    if git.state["headTreeHash"] != git.state["indexStateHash"]
        && git.unstaged_path.is_none()
        && git.staged_patch
            == format!("diff --git a/{path} b/{path}\nold mode 100644\nnew mode 100755\n").as_bytes()
        && matches!(
            semctx_verify_diff::legacy_changed_files(&git.staged_patch),
            Err(semctx_verify_diff::VerifyDiffError::UnsupportedPatch)
        ));
    if (clean || mode_only) && source == StagedSource::Changed {
        return Err("staged SQL Git state is outside the requested scope".into());
    }
    let changed = if clean || mode_only {
        Vec::new()
    } else {
        let changed = semctx_verify_diff::legacy_changed_files(&git.staged_patch)?;
        if changed.is_empty()
            || changed.iter().any(|path| !paths.contains(path))
            || git.unstaged_path.as_ref().is_some_and(|unstaged| {
                changed.as_slice() != [unstaged.as_str()]
                    || !restored && !matches!(semctx_verify_diff::legacy_changed_files(&git.working_patch), Ok(files) if files == changed)
            })
        {
            return Err("expected staged changes in authenticated SQL files".into());
        }
        changed
    };
    let historical = reconstruct_checked_out_clean_git_state(root)?;
    let matching_content = historical["contentStateHash"] == git.state["contentStateHash"]
        && historical["repositoryStateHash"] == git.state["repositoryStateHash"];
    if historical["headCommit"] != git.state["headCommit"]
        || historical["headTreeHash"] != git.state["headTreeHash"]
        || clean && historical != git.state
        || source == StagedSource::MixedWorkingTree && matching_content != restored
        || restored
            && (historical["workingStateHash"] != git.state["workingStateHash"]
                || historical["analyzedSourceHash"] != git.state["analyzedSourceHash"]
                || historical["indexStateHash"] == git.state["indexStateHash"])
    {
        return Err("historical SQL HEAD differs from staged observation".into());
    }

    read_immutable_checkpointed_index(root, |database| {
        let (metadata, raw) = read_checkpointed_generation(database)?;
        let indexed_at = metadata
            .get("indexed_at")
            .filter(|text| canonical_recorded_time(text))
            .ok_or("unsupported historical SQL index time")?;
        let expected = semctx_sql_index::prepare_index(root, &capture, indexed_at, tool_version)?;
        let rows = validate_sql_v2_generation(&metadata, raw, &expected)?;
        let empty = semctx_verify_diff::compute_legacy_diff(&[], &rows, &config, &[])?;
        if empty.report["verdict"] != "PASS" {
            return Err("expected verified historical SQL PASS".into());
        }
        let input = json!({
            "before": historical,
            "after": historical,
            "analyzedSourceHash": historical["analyzedSourceHash"],
            "verdict": empty.report["verdict"],
            "recordedAt": indexed_at,
        });
        if verification_state_bytes(&input.to_string())? != prior.bytes() {
            return Err("historical SQL baseline differs from verified HEAD".into());
        }

        let verification = if restored {
            let mut verification = empty;
            let unknowns = verification.report["unknowns"]
                .as_array_mut()
                .ok_or("missing restored SQL verification unknowns")?;
            unknowns.push(json!(WORKING_DIFF_UNKNOWN));
            Some(verification)
        } else if clean {
            Some(empty)
        } else if mode_only {
            None
        } else {
            let co_changes = crate::index_record::worktree_co_changes(root, &changed, &head)?;
            let patch = match source {
                StagedSource::MixedWorkingTree => &git.working_patch,
                StagedSource::Ordinary | StagedSource::Changed => &git.staged_patch,
            };
            let mut verification =
                semctx_verify_diff::compute_legacy_diff(patch, &rows, &config, &co_changes)?;
            let unknowns = verification.report["unknowns"]
                .as_array_mut()
                .ok_or("missing staged SQL verification unknowns")?;
            let unknown = json!(crate::index_v2_shared::STALE_BASELINE_UNKNOWN);
            if !unknowns.contains(&unknown) {
                unknowns.push(unknown);
            }
            Some(verification)
        };

        before_final_observation()?;
        if capture_staged_sql_diff(root)? != git
            || select_head_sql(root, &head, config.clone())? != (paths, capture)
        {
            return Err("staged SQL evidence changed during capture".into());
        }
        if !config_file.matches(RetainedInput::open(
            anchor.current_workspace()?,
            OsStr::new(CONFIG),
        )?)? {
            return Err("staged SQL configuration changed during capture".into());
        }
        if !index.matches(read_git_index(root)?)? {
            return Err("staged SQL Git index changed during capture".into());
        }
        prior.revalidate(root)?;
        anchor.current_workspace()?;
        Ok(verification)
    })?
    .ok_or_else(|| ModeOnly.into())
}

fn projected_config(root: &Path, bytes: &[u8]) -> Result<Value, Box<dyn Error>> {
    let ConfigProjection::Parsed(config) = project_config(std::str::from_utf8(bytes)?) else {
        return Err("unsupported staged SQL configuration".into());
    };
    let ConfigProjection::Parsed(default) = project_config(DEFAULT_CONFIG) else {
        return Err("missing default SQL configuration".into());
    };
    let version = config.version();
    let mut config = config.into_json();
    if version != ConfigVersion::V1 || config != default.into_json() {
        return Err("staged SQL requires the default legacy configuration".into());
    }
    config["repositoryRoot"] = json!(root.to_str().ok_or("invalid staged SQL root")?);
    Ok(config)
}

fn select_head_sql(
    root: &Path,
    head: &str,
    config: Value,
) -> Result<(Vec<String>, Value), Box<dyn Error>> {
    let listing = git(root, &["ls-tree", "-r", "-z", "--full-tree", head])?;
    let tree = std::str::from_utf8(&listing)?
        .strip_suffix('\0')
        .ok_or("invalid historical SQL tree")?;
    let mut entries = tree.split('\0');
    let (ignore_path, ignore_object) =
        ordinary_blob_entry(entries.next().ok_or("missing HEAD ignore")?)?;
    let ignore_bytes = read_local_git_blob(root, ignore_object, 1024 * 1024)?;
    if ignore_path != ".gitignore"
        || !matches!(ignore_bytes.as_slice(), b"/.semctx/\n" | b".semctx/\n")
    {
        return Err("unsupported historical SQL selection".into());
    }
    let mut sources = BTreeMap::new();
    for entry in entries {
        let (path, object) = ordinary_blob_entry(entry)?;
        if !ordinary_sql_name(path) || sources.insert(path.to_owned(), object).is_some() {
            return Err("unsupported historical SQL selection".into());
        }
    }
    let paths = sources.keys().cloned().collect();
    let (files, candidates) = semctx_sql_index::project_legacy_head_sql_files(root, sources)?;
    let raw_status = git(root, &["status", "--porcelain=v2", "--branch", "-z"])?;
    let mut fields = raw_status.split(|byte| *byte == 0);
    let head_record = format!("# branch.oid {head}");
    if fields.next() != Some(head_record.as_bytes()) {
        return Err("Git HEAD changed during SQL source capture".into());
    }
    let branch = fields
        .next()
        .filter(|field| field.starts_with(b"# branch.head "))
        .ok_or("missing staged SQL branch")?;
    let status = [head_record.as_bytes(), b"\0", branch, b"\0"].concat();
    let analyzer: Value = serde_json::from_str(ANALYZER)?;
    let repository = root
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or("invalid staged SQL repository")?;
    Ok((
        paths,
        json!({
            "config": config,
            "files": files,
            "candidates": candidates,
            "producer": {"identity":analyzer["name"],"version":analyzer["version"]},
            "dialectVersion": analyzer["dependencies"]["typescript"],
            "gitStatus": status,
            "trackedPatch": [],
            "repositoryIdentity": format!("repo:{repository}")
        }),
    ))
}

fn ordinary_blob_entry(entry: &str) -> Result<(&str, &str), Box<dyn Error>> {
    let (metadata, path) = entry
        .split_once('\t')
        .ok_or("invalid historical SQL tree record")?;
    let object = metadata
        .strip_prefix("100644 blob ")
        .ok_or("non-ordinary historical SQL mode")?;
    Ok((path, object))
}

fn ordinary_sql_name(path: &str) -> bool {
    path.strip_suffix(".sql").is_some_and(|stem| {
        !stem.is_empty()
            && !stem.starts_with('.')
            && stem
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

#[derive(PartialEq, Eq)]
struct StagedSqlDiff {
    state: Value,
    staged_patch: Vec<u8>,
    working_patch: Vec<u8>,
    unstaged_path: Option<String>,
}

pub(super) fn verify_indexed_worktree(
    root: &Path,
) -> Option<semctx_verify_diff::LegacyVerification> {
    let anchor = FirstIndexWorkspace::from_root(root).ok()?;
    verify_indexed_staged_sql(&anchor).ok().or_else(|| {
        let version = crate::index_v2_shared::tool_version()?;
        observe(&anchor, &version, StagedSource::MixedWorkingTree, || Ok(())).ok()
    })
}

fn verify_indexed_staged_sql(
    anchor: &FirstIndexWorkspace,
) -> Result<semctx_verify_diff::LegacyVerification, Box<dyn Error>> {
    let root = anchor.root_path();
    let index = read_git_index(root)?;
    let config_file = RetainedInput::open(anchor.current_workspace()?, OsStr::new(CONFIG))?;
    let baseline = capture_baseline(root)?;
    let git = capture_staged_sql_diff(root)?;
    let changed = semctx_verify_diff::legacy_changed_files(&git.working_patch)?;
    let [path] = changed.as_slice() else {
        return Err("expected one indexed SQL edit".into());
    };
    if git.unstaged_path.is_some() {
        return Err("expected matching staged and working SQL content".into());
    }
    let raw = semctx_sql_index::capture_staged_sql_reconciliation(root, path)?;
    crate::index_record::validate_change_scope(&git.working_patch, &raw)?;
    let capture = unstaged_postimage(&raw, path)?;
    let mut previous_git = git.state.clone();
    previous_git["indexStateHash"] = git.state["headTreeHash"].clone();
    let version = crate::index_v2_shared::tool_version().ok_or("missing tool version")?;

    read_immutable_checkpointed_index(root, |database| {
        let (metadata, rows) = read_checkpointed_generation(database)?;
        let indexed_at = metadata
            .get("indexed_at")
            .filter(|text| canonical_recorded_time(text))
            .ok_or("missing indexed SQL timestamp")?;
        let expected = semctx_sql_index::prepare_index(root, &capture, indexed_at, &version)?;
        let rows = validate_sql_v2_generation(&metadata, rows, &expected)?;
        let mut verification = crate::index_record::verify_worktree(
            root,
            &(git.state.clone(), git.working_patch.clone()),
            &raw,
            &rows,
        )?;
        let input = json!({
            "before": previous_git, "after": previous_git,
            "analyzedSourceHash": git.state["analyzedSourceHash"],
            "verdict": verification.report["verdict"], "recordedAt": indexed_at,
        });
        if verification_state_bytes(&input.to_string())? != baseline.bytes() {
            return Err("recorded SQL postimage differs from verified prior worktree".into());
        }
        let unknowns = verification.report["unknowns"]
            .as_array_mut()
            .ok_or("missing verification unknowns")?;
        unknowns.push(json!(WORKING_DIFF_UNKNOWN));
        if capture_staged_sql_diff(root)? != git
            || semctx_sql_index::capture_staged_sql_reconciliation(root, path)? != raw
            || !config_file.matches(RetainedInput::open(
                anchor.current_workspace()?,
                OsStr::new(CONFIG),
            )?)?
            || !index.matches(read_git_index(root)?)?
        {
            return Err("indexed SQL worktree changed during verification".into());
        }
        baseline.revalidate(root)?;
        anchor.current_workspace()?;
        Ok(verification)
    })
}

fn unstaged_postimage(raw: &Value, path: &str) -> Result<Value, Box<dyn Error>> {
    let status: Vec<u8> = serde_json::from_value(raw["gitStatus"].clone())?;
    let (headers, record) = std::str::from_utf8(&status)?
        .strip_suffix('\0')
        .and_then(|status| status.rsplit_once('\0'))
        .ok_or("missing staged SQL status")?;
    let fields = record.split(' ').collect::<Vec<_>>();
    let [
        "1",
        "M.",
        "N...",
        "100644",
        "100644",
        "100644",
        head,
        _,
        changed,
    ] = fields.as_slice()
    else {
        return Err("unsupported staged SQL status".into());
    };
    if *changed != path {
        return Err("staged SQL status path changed".into());
    }
    let mut prior = raw.clone();
    let status = format!("{headers}\u{0}1 .M N... 100644 100644 100644 {head} {head} {path}\0");
    prior["gitStatus"] = json!(status.into_bytes());
    Ok(prior)
}

fn capture_staged_sql_diff(root: &Path) -> Result<StagedSqlDiff, Box<dyn Error>> {
    let unstaged = git(
        root,
        &[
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
    let (state, working_patch) = if unstaged.is_empty() {
        capture_staged_git_observation(root)?
    } else {
        capture_mixed_git_observation(root)
            .or_else(|_| capture_restored_worktree_git_observation(root))?
    };
    let unstaged_path = if unstaged.is_empty() {
        None
    } else {
        let path = std::str::from_utf8(&unstaged)?
            .strip_suffix('\0')
            .and_then(|entry| entry.splitn(3, '\t').nth(2))
            .filter(|path| ordinary_sql_name(path))
            .ok_or("expected one unstaged ordinary SQL path")?;
        Some(path.to_owned())
    };
    let head = state["headCommit"]
        .as_str()
        .ok_or("missing staged SQL head")?;
    let staged_patch = capture_index_patch(root, head)?;
    if unstaged_path.is_none() && staged_patch != working_patch {
        return Err("working patch differs from staged-only SQL input".into());
    }
    Ok(StagedSqlDiff {
        state,
        staged_patch,
        working_patch,
        unstaged_path,
    })
}

fn capture_index_patch(root: &Path, head: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    git(
        root,
        &[
            "diff",
            "--staged",
            "--relative",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            head,
            "--",
        ],
    )
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, Box<dyn Error>> {
    let args: Vec<_> = [
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "diff.autoRefreshIndex=false",
    ]
    .into_iter()
    .chain(args.iter().copied())
    .collect();
    let output = git_object_output(root, &args, 1024 * 1024)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err("unsupported bounded staged SQL Git observation".into());
    }
    Ok(output.stdout)
}

#[test]
fn authenticates_staged_sql_head_and_refuses_late_input_drift() -> Result<(), Box<dyn Error>> {
    use std::{fs, process::Command};

    let temporary = tempfile::tempdir()?;
    let root = temporary.path().canonicalize()?;
    let command = |arguments: &[&str]| -> std::io::Result<()> {
        let output = Command::new("git")
            .current_dir(&root)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(arguments)
            .output()?;
        if !output.status.success() {
            return Err(std::io::Error::other(format!("{arguments:?}: {output:?}")));
        }
        Ok(())
    };
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let config_file = workspace.join(CONFIG);
    let source = root.join("schema.sql");
    let companion = root.join("second.sql");
    let companion_head = "CREATE TABLE ledger (entry integer primary key);\n";
    let companion_staged = "CREATE TABLE ledger (entry integer primary key, label text);\n";
    let baseline = workspace.join("verification-state.json");
    let database = workspace.join("semctx.db");
    const HEAD_SQL: &str = "CREATE TABLE account (id integer primary key);\n\n-- next migration\n\nCREATE TABLE invoice (id integer primary key);\n";
    const STAGED_SQL: &str = "CREATE TABLE account (id integer primary key, staged_label text);\n\n-- next migration\n\nCREATE TABLE invoice (id integer primary key);\n";
    const LATE_SQL: &str = "CREATE TABLE account (id integer primary key, late_label text);\n\n-- next migration\n\nCREATE TABLE invoice (id integer primary key);\n";
    const CLOCK: &str = "2026-12-01T10:00:00.000Z";
    let version = crate::index_v2_shared::tool_version().ok_or("missing tool version")?;

    fs::write(&source, HEAD_SQL)?;
    fs::write(&companion, companion_head)?;
    fs::write(root.join(".gitignore"), "/.semctx/\n")?;
    fs::write(&config_file, DEFAULT_CONFIG)?;
    command(&["init", "--template=", "-qb", "main"])?;
    command(&["add", "-f", "--", ".gitignore", "schema.sql", "second.sql"])?;
    command(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.test",
        "commit",
        "-qm",
        "test",
    ])?;
    let clean = semctx_verification_state_native::capture_clean_git_state(&root)?;
    let mut prepared = semctx_sql_index::prepare_index(
        &root,
        &semctx_sql_index::capture(&root)?,
        CLOCK,
        &version,
    )?;
    prepared.rows["metadata"] = serde_json::to_value(prepared.metadata)?;
    let snapshot = serde_json::from_value(prepared.rows)?;
    semctx_index_write::write_fresh_index(&database, &snapshot)?;
    let recorded = json!({
        "before":clean,"after":clean,"analyzedSourceHash":clean["analyzedSourceHash"],
        "verdict":"PASS","recordedAt":CLOCK
    });
    semctx_verification_state_native::publish_first(&root, &recorded.to_string())?;
    let anchor = FirstIndexWorkspace::from_root(&root)?;
    assert!(observe(&anchor, &version, StagedSource::Changed, || Ok(())).is_err());
    let clean_index = read_git_index(&root)?;
    let clean = observe(&anchor, &version, StagedSource::Ordinary, || Ok(()))?;
    assert_eq!(clean.report["changedFiles"], json!([]));
    assert_eq!(
        clean.report["unknowns"],
        json!(["No changes detected in the diff."])
    );
    assert_eq!(clean.impacted_nodes, 0);
    assert!(clean_index.matches(read_git_index(&root)?)?);
    let late_clean = observe(&anchor, &version, StagedSource::Ordinary, || {
        fs::write(&source, STAGED_SQL)
    });
    assert!(late_clean.is_err());
    assert!(clean_index.matches(read_git_index(&root)?)?);
    fs::write(&source, STAGED_SQL)?;
    command(&["add", "--", "schema.sql"])?;

    let observed = observe(&anchor, &version, StagedSource::Changed, || Ok(()))?;
    assert_eq!(observed.report["changedFiles"], json!(["schema.sql"]));
    assert_eq!(observed.impacted_nodes, 1);
    assert_eq!(
        observed.report["unknowns"],
        json!([crate::index_v2_shared::STALE_BASELINE_UNKNOWN])
    );
    let three_hunks = STAGED_SQL
        .replace("-- next migration", "-- third hunk")
        .replace(
            "CREATE TABLE invoice (id integer primary key);",
            "CREATE TABLE invoice (id integer primary key, due text);",
        );
    fs::write(&source, &three_hunks)?;
    command(&["add", "--", "schema.sql"])?;
    let multi_hunk_index = read_git_index(&root)?;
    let staged = observe(&anchor, &version, StagedSource::Changed, || Ok(()))?;
    assert_eq!(staged.report["changedFiles"], json!(["schema.sql"]));
    fs::write(
        &source,
        three_hunks.replace("staged_label", "unstaged_label"),
    )?;
    let mixed = observe(&anchor, &version, StagedSource::Changed, || Ok(()))?;
    assert_eq!(staged.report, mixed.report);
    assert_eq!(staged.impacted_nodes, mixed.impacted_nodes);
    assert!(multi_hunk_index.matches(read_git_index(&root)?)?);
    fs::write(&source, STAGED_SQL)?;
    command(&["add", "--", "schema.sql"])?;

    fs::write(&companion, companion_staged)?;
    command(&["add", "--", "second.sql"])?;
    let multi_file = observe(&anchor, &version, StagedSource::Ordinary, || Ok(()))?;
    assert_eq!(
        multi_file.report["changedFiles"],
        json!(["schema.sql", "second.sql"])
    );
    let late_second = observe(&anchor, &version, StagedSource::Ordinary, || {
        fs::write(&companion, companion_staged.replace("label", "late_label"))?;
        command(&["add", "--", "second.sql"])
    });
    assert!(late_second.is_err_and(|e| e.to_string().contains("evidence changed")));
    fs::write(&companion, companion_head)?;
    command(&["add", "--", "second.sql"])?;

    let db_bytes = fs::read(&database)?;
    let v3 = fs::read(&baseline)?;
    let before_index = fs::read(root.join(".git/index"))?;

    let config_drift = observe(&anchor, &version, StagedSource::Changed, || {
        fs::write(&config_file, format!("{DEFAULT_CONFIG}\n"))
    });
    assert!(config_drift.is_err_and(|e| e.to_string().contains("configuration changed")));
    fs::write(&config_file, DEFAULT_CONFIG)?;
    assert_eq!(fs::read(root.join(".git/index"))?, before_index);

    let restaged = observe(&anchor, &version, StagedSource::Changed, || {
        fs::write(&source, LATE_SQL)?;
        command(&["add", "--", "schema.sql"])
    });
    assert!(restaged.is_err_and(|e| e.to_string().contains("evidence changed")));
    assert_eq!(fs::read_to_string(&source)?, LATE_SQL);
    fs::write(&source, HEAD_SQL)?;
    assert!(observe(&anchor, &version, StagedSource::Changed, || Ok(())).is_err());
    fs::write(&source, STAGED_SQL)?;
    command(&["add", "--", "schema.sql"])?;
    command(&["config", "diff.autoRefreshIndex", "true"])?;
    fs::write(&source, LATE_SQL)?;
    fs::File::open(root.join(".gitignore"))?
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(12_345))?;
    let mixed_index = read_git_index(&root)?;
    let mixed = observe(&anchor, &version, StagedSource::Changed, || Ok(()))?;
    assert_eq!(mixed.report, observed.report);
    assert_eq!(mixed.impacted_nodes, observed.impacted_nodes);
    assert!(mixed_index.matches(read_git_index(&root)?)?);
    let late_worktree = observe(&anchor, &version, StagedSource::Changed, || {
        fs::write(&source, HEAD_SQL)
    });
    assert!(late_worktree.is_err());
    assert!(mixed_index.matches(read_git_index(&root)?)?);
    fs::write(&source, format!("{HEAD_SQL}\n-- staged comment only\n"))?;
    command(&["add", "--", "schema.sql"])?;
    fs::write(&source, LATE_SQL)?;
    let mixed_index = read_git_index(&root)?;
    let mixed_worktree = observe(&anchor, &version, StagedSource::MixedWorkingTree, || Ok(()))?;
    let mixed_staged = observe(&anchor, &version, StagedSource::Changed, || Ok(()))?;
    assert_eq!(mixed_worktree.report["changedFiles"], json!(["schema.sql"]));
    assert_eq!(mixed_worktree.impacted_nodes, 1);
    assert_eq!(mixed_staged.impacted_nodes, 0);
    assert!(mixed_index.matches(read_git_index(&root)?)?);
    let late_worktree = observe(&anchor, &version, StagedSource::MixedWorkingTree, || {
        fs::write(&source, HEAD_SQL)
    });
    assert!(late_worktree.is_err());
    assert!(mixed_index.matches(read_git_index(&root)?)?);
    let restored = observe(&anchor, &version, StagedSource::MixedWorkingTree, || Ok(()))?;
    assert_eq!(restored.report["changedFiles"], json!([]));
    assert_eq!(restored.report["verdict"], "PASS");
    assert_eq!(
        restored.report["unknowns"],
        json!([
            "No changes detected in the diff.",
            "Could not confirm index binding (STALE: WORKING_DIFF_MISMATCH); impact is reported without a freshness proof.",
        ])
    );
    assert!(mixed_index.matches(read_git_index(&root)?)?);
    assert!(capture_mixed_git_observation(&root).is_err());
    assert!(observe(&anchor, &version, StagedSource::Changed, || Ok(())).is_err());
    let late_restored = observe(&anchor, &version, StagedSource::MixedWorkingTree, || {
        fs::write(&source, LATE_SQL)
    });
    assert!(late_restored.is_err());
    assert_eq!(fs::read_to_string(&source)?, LATE_SQL);
    fs::write(&source, STAGED_SQL)?;
    command(&["add", "--", "schema.sql"])?;

    let forged = v3
        .windows(4)
        .position(|bytes| bytes == b"PASS")
        .ok_or("missing verdict")?;
    let mut forged_v3 = v3.clone();
    forged_v3[forged..forged + 4].copy_from_slice(b"WARN");
    fs::write(&baseline, &forged_v3)?;
    assert!(
        observe(&anchor, &version, StagedSource::Changed, || Ok(()))
            .is_err_and(|e| e.to_string().contains("baseline differs"))
    );
    assert_eq!(fs::read(&baseline)?, forged_v3);
    fs::write(&baseline, &v3)?;
    let copied = workspace.join("replacement.db");
    fs::write(&copied, &db_bytes)?;
    let replaced = observe(&anchor, &version, StagedSource::Changed, || {
        fs::rename(&copied, &database)
    });
    assert!(replaced.is_err_and(|e| e.to_string().contains("immutable generation capture")));
    let sidecar = workspace.join("semctx.db-wal");
    fs::write(&sidecar, b"sentinel sidecar")?;
    assert!(observe(&anchor, &version, StagedSource::Changed, || Ok(())).is_err());
    assert_eq!(fs::read(sidecar)?, b"sentinel sidecar");
    assert_eq!(fs::read(&database)?, db_bytes);
    assert_eq!(fs::read(&baseline)?, v3);
    Ok(())
}
