use crate::index_read::{STALE_BASELINE_UNKNOWN, canonical_recorded_time};
use crate::index_record::{recording_input, validate_sql_v2_generation, worktree_co_changes};
use semctx_index_publication::EmptySemanticRead;
use semctx_index_snapshot::read_immutable_checkpointed_index;
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_sql_index::{prepare_index, reconstruct_sql_v2_preimage};
use semctx_verification_state_native::{
    capture_baseline, capture_recordable_git_observation,
    capture_single_unstaged_git_observation_with_clean_preimage,
    reconstruct_checked_out_clean_git_state, verification_state_bytes,
};
use semctx_verify_diff::{
    compute_globs_v2_clean_diff, compute_stale_sql_v2_replacement, legacy_changed_files,
};
use serde_json::Value;
use std::error::Error;
use std::io;
use std::path::{Component, Path};

use crate::anchored_local_read::RetainedInput;
use rustix::fs::{Mode, OFlags, open, openat};

#[cfg(feature = "sql-v2-ordinary-record-preview")]
mod local_inputs;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn open_migration(root: &Path, path: &Path) -> io::Result<RetainedInput> {
    use std::os::fd::AsFd;
    let mut directory = open(root, DIRECTORY, Mode::empty())?;
    let mut components = path.components().peekable();
    while let Some(Component::Normal(name)) = components.next() {
        if components.peek().is_none() {
            return RetainedInput::open(directory.as_fd(), name);
        }
        directory = openat(&directory, name, DIRECTORY, Mode::empty())?;
    }
    Err(io::Error::other(
        "expected a relative SQL v2 migration path",
    ))
}

pub(super) fn observe_tracked_edit(root: &Path, version: &str) -> Result<Value, Box<dyn Error>> {
    observe_tracked_edit_before_readback(root, version, || Ok(()))
}

fn observe_tracked_edit_before_readback(
    root: &Path,
    version: &str,
    before_readback: impl FnOnce() -> io::Result<()>,
) -> Result<Value, Box<dyn Error>> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let root = anchor.root_path();
    let config_name = std::ffi::OsStr::new("config.json");
    let retained_config = RetainedInput::open(anchor.current_workspace()?, config_name)?;
    semctx_sql_index::project_sql_v2_config(root, std::str::from_utf8(&retained_config.bytes)?)?;
    let semantic = EmptySemanticRead::observe_at(anchor.current_workspace()?)
        .map_err(|_| "unsupported SQL v2 semantic inputs")?;
    let baseline = capture_baseline(root)?;
    let (git, historical) = if cfg!(feature = "sql-v2-ordinary-record-preview") {
        capture_single_unstaged_git_observation_with_clean_preimage(root)?
    } else {
        (
            capture_recordable_git_observation(root)?,
            reconstruct_checked_out_clean_git_state(root)?,
        )
    };
    let changed = legacy_changed_files(&git.1)?;
    let [path] = changed.as_slice() else {
        return Err("unsupported SQL v2 tracked edit scope".into());
    };
    let migration = Path::new(path);
    let retained_migration = open_migration(root, migration)?;
    let capture = reconstruct_sql_v2_preimage(root, path)?;
    if capture["sqlV2RawConfig"].as_str().map(str::as_bytes) != Some(&retained_config.bytes)
        || capture["sqlV2EditedCheckout"].as_str().map(str::as_bytes)
            != Some(&retained_migration.bytes)
    {
        return Err("retained SQL v2 input differs from Git capture".into());
    }
    let full_patch: Vec<u8> = serde_json::from_value(capture["sqlV2TrackedEditPatch"].clone())?;
    if legacy_changed_files(&full_patch)? != changed {
        return Err("SQL v2 Git patch and retained preimage differ".into());
    }
    let head = historical["headCommit"]
        .as_str()
        .ok_or("missing SQL v2 preimage HEAD")?;
    if capture["sqlV2Head"] != head
        || git.0["headCommit"] != head
        || git.0["indexStateHash"] != historical["indexStateHash"]
        || git.0["headTreeHash"] != historical["headTreeHash"]
        || git.0["repositoryStateHash"] == historical["repositoryStateHash"]
        || git.0["contentStateHash"] == historical["contentStateHash"]
    {
        return Err("SQL v2 preimage does not bind the checked-out edit".into());
    }
    let (meta, raw) = read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
    let time = meta
        .get("indexed_at")
        .filter(|text| canonical_recorded_time(text))
        .ok_or("unsupported SQL v2 index time")?;
    let expected = prepare_index(root, &capture, time, version)?;
    let rows = validate_sql_v2_generation(&meta, raw, &expected)?;
    let before = compute_globs_v2_clean_diff(&[], &rows, &capture["config"])?;
    if before["verdict"] != "PASS"
        || verification_state_bytes(&recording_input(
            &historical,
            &historical,
            &historical,
            &before,
            time,
        ))? != baseline.bytes()
    {
        return Err("unsupported SQL v2 baseline for the clean Git preimage".into());
    }
    let changes = worktree_co_changes(root, &changed, head)?;
    let report = compute_stale_sql_v2_replacement(
        &git.1,
        path,
        &rows,
        &capture["config"],
        &changes,
        STALE_BASELINE_UNKNOWN,
    )?;
    if report["verdict"] != "BLOCK" || reconstruct_sql_v2_preimage(root, path)? != capture {
        return Err("SQL v2 verification source changed during capture".into());
    }
    let final_index = prepare_index(root, &capture, time, version)?;
    if final_index.seal != expected.seal || final_index.metadata != expected.metadata {
        return Err("SQL v2 semantic or evidence inputs changed during capture".into());
    }
    #[cfg(feature = "sql-v2-ordinary-record-preview")]
    let local_inputs = local_inputs::Snapshot::read(&anchor, &capture)?;
    if capture_recordable_git_observation(root)? != git {
        return Err("SQL v2 Git observation changed before final index readback".into());
    }
    before_readback()?;
    let workspace = anchor.current_workspace()?;
    if !semantic.still_matches_at(workspace) {
        return Err("SQL v2 semantic inputs changed before final index readback".into());
    }
    if !retained_config.matches(RetainedInput::open(workspace, config_name)?)? {
        return Err("SQL v2 configuration changed before final index readback".into());
    }
    if !retained_migration.matches(open_migration(root, migration)?)? {
        return Err("SQL v2 migration changed before final index readback".into());
    }
    let (meta, raw) = read_immutable_checkpointed_index(root, read_checkpointed_generation)?;
    validate_sql_v2_generation(&meta, raw, &expected)?;
    baseline.revalidate(root)?;
    #[cfg(feature = "sql-v2-ordinary-record-preview")]
    local_inputs.require_current(&anchor, &capture)?;
    anchor.current_workspace()?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, fs, process::Command};

    #[test]
    fn local_inputs_are_checked_after_final_git_before_readback() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let workspace = root.join(".semctx");
        let config = workspace.join("config.json");
        let migration = root.join("migrations/schema.sql");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(migration.parent().unwrap()).unwrap();
        fs::write(&migration, "CREATE TABLE account (id integer);\n").unwrap();
        let additional_sql = root.join("migrations/read-only.sql");
        let batch = root.join("setup.bat");
        let manifest = root.join("scratch/Package.JSON");
        let extended = cfg!(feature = "sql-v2-ordinary-record-preview");
        let mut tracked = vec!["add", "-f", "--", "migrations/schema.sql"];
        if extended {
            fs::write(&additional_sql, "CREATE TABLE audit (id integer);\n").unwrap();
            fs::write(root.join(".gitattributes"), "*.bat text eol=crlf\n").unwrap();
            fs::write(&batch, "@echo baseline\r\n").unwrap();
            fs::create_dir(manifest.parent().unwrap()).unwrap();
            tracked.extend(["migrations/read-only.sql", ".gitattributes", "setup.bat"]);
        }
        for args in [
            &["init", "-q"][..],
            &["config", "core.autocrlf", "false"],
            &tracked,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-qm",
                "schema",
            ],
        ] {
            let result = Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
        fs::write(root.join(".git/info/exclude"), "/.semctx/\n/scratch/\n").unwrap();
        let mut policy: Value = serde_json::from_str(include_str!(
            "../../../../packages/core/src/config-defaults-v1.json"
        ))
        .unwrap();
        policy["version"] = serde_json::json!(2);
        policy["selectionMode"] = serde_json::json!("globs-v1");
        policy["include"] = serde_json::json!([if extended {
            "migrations/**/*.sql"
        } else {
            "migrations/schema.sql"
        }]);
        policy["docsDirs"] = serde_json::json!([]);
        policy["languages"] =
            serde_json::json!({"typescript":"off","python":"off","markdown":"off","sql":"on"});
        let policy = policy.to_string();
        fs::write(&config, &policy).unwrap();
        let args = [
            "index",
            "--record",
            "--json",
            "--root",
            root.to_str().unwrap(),
            "--sql-v2-first-record-preview",
        ]
        .map(OsString::from);
        assert!(matches!(
            crate::index_record::run(&args),
            Some(crate::index_record::Outcome::Recorded { .. })
        ));

        let database = workspace.join("semctx.db");
        let state = workspace.join("verification-state.json");
        let expected_database = fs::read(&database).unwrap();
        let expected_state = fs::read(&state).unwrap();
        let edit = "CREATE TABLE account (id bigint);\n";
        fs::write(&migration, edit).unwrap();
        let version = crate::index_read::tool_version().unwrap();
        assert_eq!(
            observe_tracked_edit(root, &version).unwrap()["verdict"],
            "BLOCK"
        );

        let mut phases = vec![
            "changed config bytes",
            "same config bytes new inode",
            "changed SQL bytes",
            "changed semantic model",
        ];
        if extended {
            phases.extend([
                "otherwise unchanged CRLF batch file",
                "otherwise unchanged selected SQL",
                "Git-ignored workspace manifest",
            ]);
        }
        for phase in phases {
            let result = observe_tracked_edit_before_readback(root, &version, || match phase {
                "changed config bytes" => fs::write(&config, format!("{policy}\n")),
                "same config bytes new inode" => {
                    let replacement = workspace.join("replacement.json");
                    fs::write(&replacement, &policy)?;
                    fs::rename(&replacement, &config)
                }
                "changed SQL bytes" => fs::write(&migration, "CREATE TABLE account (id text);\n"),
                "changed semantic model" => {
                    let semantic = workspace.join("semantic");
                    fs::create_dir(&semantic)?;
                    fs::write(semantic.join("goals.sem"), "# Model appeared after Git\n")
                }
                "otherwise unchanged CRLF batch file" => fs::write(&batch, "@echo changed!\r\n"),
                "otherwise unchanged selected SQL" => {
                    fs::write(&additional_sql, "CREATE TABLE audit (id bigint);\n")
                }
                "Git-ignored workspace manifest" => {
                    fs::write(&manifest, r#"{"name":"late-workspace"}"#)
                }
                _ => unreachable!(),
            });
            let expected = match phase {
                "changed SQL bytes" => "migration changed",
                "changed semantic model" => "semantic inputs changed",
                "otherwise unchanged CRLF batch file" | "otherwise unchanged selected SQL" => {
                    "tracked local inputs changed"
                }
                "Git-ignored workspace manifest" => "unsupported SQL discovery workspace layout",
                _ => "configuration changed",
            };
            assert!(
                result.unwrap_err().to_string().contains(expected),
                "{phase}"
            );
            assert_eq!(fs::read(&database).unwrap(), expected_database);
            assert_eq!(fs::read(&state).unwrap(), expected_state);
            fs::write(&config, &policy).unwrap();
            fs::write(&migration, edit).unwrap();
            if phase == "changed semantic model" {
                fs::remove_file(workspace.join("semantic/goals.sem")).unwrap();
                fs::remove_dir(workspace.join("semantic")).unwrap();
            }
            if extended {
                fs::write(&additional_sql, "CREATE TABLE audit (id integer);\n").unwrap();
                fs::write(&batch, "@echo baseline\r\n").unwrap();
                if manifest.is_file() {
                    fs::remove_file(&manifest).unwrap();
                }
            }
        }
    }
}
