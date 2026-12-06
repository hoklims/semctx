use crate::{
    anchored_local_read::{RetainedInput, open_nofollow_directory_chain},
    index_read::canonical_recorded_time,
    index_record::validate_sql_v2_generation,
};
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use semctx_git_observation::{git_object_output, read_local_git_blob};
use semctx_index_snapshot::read_immutable_checkpointed_index;
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_verification_state_native::{
    capture_baseline, capture_staged_git_observation, reconstruct_checked_out_clean_git_state,
    verification_state_bytes,
};
use serde_json::{Value, json};
use std::{error::Error, ffi::OsStr, os::fd::AsFd, path::Path};

const DEFAULT_CONFIG: &str = include_str!("../../../../packages/core/src/config-defaults-v1.json");
const ANALYZER: &str = include_str!("../../../../packages/ts-analyzer/package.json");
const CONFIG: &str = "config.json";

pub(super) fn run(args: &semctx_cli_args::ParsedArgs<'_>) -> Option<super::Outcome> {
    use semctx_cli_args::FlagValue;

    if args.positionals() != ["verify", "diff"]
        || !args.duplicate_flags().is_empty()
        || !args.flag_bool("staged")
        || args.flags().iter().any(|(name, value)| {
            *name != "root"
                && (!matches!(*name, "json" | "staged" | "staged-sql-v1-preview")
                    || *value != FlagValue::Present)
        })
    {
        return None;
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
        None if args.flags().iter().all(|(name, _)| *name != "root") => Path::new("."),
        _ => return None,
    };
    let anchor = FirstIndexWorkspace::from_root(root).ok()?;
    let version = crate::index_read::tool_version()?;
    let verification = observe(&anchor, &version, || Ok(())).ok()?;
    let exit = if verification.report["verdict"] == "BLOCK" {
        3
    } else {
        0
    };
    let (stdout, stderr) = if args.flag_bool("json") {
        (
            serde_json::to_string_pretty(&verification.report).ok()?,
            None,
        )
    } else {
        super::render_text_source(
            &verification.report,
            verification.impacted_nodes,
            crate::index_read::color_enabled(),
            "staged changes",
        )?
    };
    Some(super::Outcome::Report {
        stdout,
        stderr,
        recorded_line: None,
        exit,
    })
}

fn observe(
    anchor: &FirstIndexWorkspace,
    tool_version: &str,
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
    let (git, patch) = capture_staged_git_observation(root)?;
    if git["headTreeHash"] == git["indexStateHash"] {
        return Err("expected one staged SQL edit".into());
    }
    let head = git["headCommit"]
        .as_str()
        .ok_or("missing staged SQL head")?
        .to_owned();
    let (path, capture) = select_head_sql(root, &head, config.clone())?;
    if semctx_verify_diff::legacy_changed_files(&patch)? != [path.as_str()]
        || semctx_verify_diff::legacy_modified_hunks(&patch)?
            .get(path.as_str())
            .is_none_or(|hunks| hunks.len() != 1)
        || capture_index_patch(root, &head)? != patch
    {
        return Err("expected a single authenticated staged SQL hunk".into());
    }
    let historical = reconstruct_checked_out_clean_git_state(root)?;
    if historical["headCommit"] != git["headCommit"]
        || historical["headTreeHash"] != git["headTreeHash"]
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

        let co_changes =
            crate::index_record::worktree_co_changes(root, std::slice::from_ref(&path), &head)?;
        let mut verification =
            semctx_verify_diff::compute_legacy_diff(&patch, &rows, &config, &co_changes)?;
        let unknowns = verification.report["unknowns"]
            .as_array_mut()
            .ok_or("missing staged SQL verification unknowns")?;
        let unknown = json!(crate::index_read::STALE_BASELINE_UNKNOWN);
        if !unknowns.contains(&unknown) {
            unknowns.push(unknown);
        }

        before_final_observation()?;
        let (current_git, current_patch) = capture_staged_git_observation(root)?;
        if current_git != git
            || current_patch != patch
            || capture_index_patch(root, &head)? != patch
            || select_head_sql(root, &head, config.clone())? != (path, capture)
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
    })
}

fn read_git_index(root: &Path) -> Result<RetainedInput, Box<dyn Error>> {
    let git = open_nofollow_directory_chain(&root.join(".git"))?
        .pop()
        .ok_or("missing staged SQL Git directory")?;
    Ok(RetainedInput::open(git.as_fd(), OsStr::new("index"))?)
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
) -> Result<(String, Value), Box<dyn Error>> {
    let listing = git(root, &["ls-tree", "-r", "-z", "--full-tree", head])?;
    let tree = std::str::from_utf8(&listing)?
        .strip_suffix('\0')
        .ok_or("invalid historical SQL tree")?;
    let entries: Vec<_> = tree.split('\0').collect();
    let [ignore, sql] = entries.as_slice() else {
        return Err("expected one SQL source and a workspace ignore in HEAD".into());
    };
    let (ignore_path, ignore_bytes) = ordinary_blob(root, ignore)?;
    let (path, text) = ordinary_blob(root, sql)?;
    if ignore_path != ".gitignore"
        || !matches!(ignore_bytes.as_str(), "/.semctx/\n" | ".semctx/\n")
        || !ordinary_sql_name(path)
    {
        return Err("unsupported historical SQL selection".into());
    }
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
        path.to_owned(),
        json!({
            "config": config,
            "files": [{"relPath":path,"role":"migration","language":null,"content":text}],
            "candidates": [{"relPath":path,"language":"sql","selectionDecision":"selected","reason":"SELECTED"}],
            "producer": {"identity":analyzer["name"],"version":analyzer["version"]},
            "dialectVersion": analyzer["dependencies"]["typescript"],
            "gitStatus": status,
            "trackedPatch": [],
            "repositoryIdentity": format!("repo:{repository}")
        }),
    ))
}

fn ordinary_blob<'a>(root: &Path, entry: &'a str) -> Result<(&'a str, String), Box<dyn Error>> {
    let (metadata, path) = entry
        .split_once('\t')
        .ok_or("invalid historical SQL tree record")?;
    let object = metadata
        .strip_prefix("100644 blob ")
        .ok_or("non-ordinary historical SQL mode")?;
    let bytes = read_local_git_blob(root, object, 1024 * 1024)?;
    Ok((path, String::from_utf8(bytes)?))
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
    let output = git_object_output(root, args, 1024 * 1024)?;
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
    let baseline = workspace.join("verification-state.json");
    let database = workspace.join("semctx.db");
    const HEAD_SQL: &str = "CREATE TABLE account (id integer primary key);\n";
    const STAGED_SQL: &str = "CREATE TABLE account (id integer primary key, staged_label text);\n";
    const LATE_SQL: &str = "CREATE TABLE account (id integer primary key, late_label text);\n";
    const CLOCK: &str = "2026-12-01T10:00:00.000Z";
    let version = crate::index_read::tool_version().ok_or("missing tool version")?;

    fs::write(&source, HEAD_SQL)?;
    fs::write(root.join(".gitignore"), "/.semctx/\n")?;
    fs::write(&config_file, DEFAULT_CONFIG)?;
    command(&["init", "--template=", "-qb", "main"])?;
    command(&["add", "-f", "--", ".gitignore", "schema.sql"])?;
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
    fs::write(&source, STAGED_SQL)?;
    command(&["add", "--", "schema.sql"])?;

    let anchor = FirstIndexWorkspace::from_root(&root)?;
    let observed = observe(&anchor, &version, || Ok(()))?;
    assert_eq!(observed.report["changedFiles"], json!(["schema.sql"]));
    assert_eq!(observed.impacted_nodes, 1);
    assert_eq!(
        observed.report["unknowns"],
        json!([crate::index_read::STALE_BASELINE_UNKNOWN])
    );
    let db_bytes = fs::read(&database)?;
    let v3 = fs::read(&baseline)?;
    let before_index = fs::read(root.join(".git/index"))?;

    let config_drift = observe(&anchor, &version, || {
        fs::write(&config_file, format!("{DEFAULT_CONFIG}\n"))
    });
    assert!(config_drift.is_err_and(|e| e.to_string().contains("configuration changed")));
    fs::write(&config_file, DEFAULT_CONFIG)?;
    assert_eq!(fs::read(root.join(".git/index"))?, before_index);

    let restaged = observe(&anchor, &version, || {
        fs::write(&source, LATE_SQL)?;
        command(&["add", "--", "schema.sql"])
    });
    assert!(restaged.is_err_and(|e| e.to_string().contains("evidence changed")));
    assert_eq!(fs::read_to_string(&source)?, LATE_SQL);
    fs::write(&source, STAGED_SQL)?;
    assert!(observe(&anchor, &version, || Ok(())).is_err());
    command(&["add", "--", "schema.sql"])?;

    let forged = v3
        .windows(4)
        .position(|bytes| bytes == b"PASS")
        .ok_or("missing verdict")?;
    let mut forged_v3 = v3.clone();
    forged_v3[forged..forged + 4].copy_from_slice(b"WARN");
    fs::write(&baseline, &forged_v3)?;
    assert!(
        observe(&anchor, &version, || Ok(()))
            .is_err_and(|e| e.to_string().contains("baseline differs"))
    );
    assert_eq!(fs::read(&baseline)?, forged_v3);
    fs::write(&baseline, &v3)?;
    let copied = workspace.join("replacement.db");
    fs::write(&copied, &db_bytes)?;
    let replaced = observe(&anchor, &version, || fs::rename(&copied, &database));
    assert!(replaced.is_err_and(|e| e.to_string().contains("immutable generation capture")));
    let sidecar = workspace.join("semctx.db-wal");
    fs::write(&sidecar, b"sentinel sidecar")?;
    assert!(observe(&anchor, &version, || Ok(())).is_err());
    assert_eq!(fs::read(sidecar)?, b"sentinel sidecar");
    assert_eq!(fs::read(&database)?, db_bytes);
    assert_eq!(fs::read(&baseline)?, v3);
    Ok(())
}
