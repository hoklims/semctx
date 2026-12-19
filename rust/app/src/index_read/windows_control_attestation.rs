use std::io;
use std::path::Path;

use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde_json::json;

use crate::anchored_local_read::windows::{HeldRegular, read_bounded};

use semctx_index_snapshot::read_checkpointed_index_health_snapshot;

use super::sql_stale::{ControlAttestationSqlObservation, assess_control_attestation_sql};

const WORKSPACE: &[&str] = &[".semctx"];
const INPUT_LIMIT: u64 = 1024 * 1024;

pub(crate) fn observe_control_attestation_sql(
    root: &Path,
) -> Option<ControlAttestationSqlObservation> {
    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
    let root = anchor.root_path();
    let no_authority_inputs = || {
        ["verification-state.json", "semantic", "working"]
            .into_iter()
            .all(|name| {
                root.join(".semctx")
                    .join(name)
                    .symlink_metadata()
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            })
    };
    if !no_authority_inputs() {
        return None;
    }
    let config = HeldRegular::open(root, WORKSPACE, "config.json").ok()?;
    let database = HeldRegular::open(root, WORKSPACE, "semctx.db").ok()?;
    let config_bytes = read_bounded(root, WORKSPACE, "config.json", INPUT_LIMIT).ok()??;
    let ConfigProjection::Parsed(projected) =
        project_config(std::str::from_utf8(&config_bytes).ok()?)
    else {
        return None;
    };
    if projected.version() != ConfigVersion::V1 {
        return None;
    }
    let mut policy = projected.into_json();
    policy["repositoryRoot"] = json!(root.to_str()?);
    let git = semctx_verification_state_native::capture_recordable_git_observation(root).ok()?;
    if !git.1.is_empty() {
        return None;
    }
    let capture = semctx_sql_index::capture(root).ok()?;
    if capture["config"] != policy {
        return None;
    }
    let files = capture["files"].as_array()?;
    if files.is_empty() {
        return None;
    }
    let mut sources = Vec::new();
    for file in files {
        let path = file["relPath"].as_str()?.strip_suffix(".sql")?;
        if path.is_empty() {
            return None;
        }
        let components = file["relPath"].as_str()?.split('/').collect::<Vec<_>>();
        let (name, directories) = components.split_last()?;
        let source = HeldRegular::open(root, directories, name).ok()?;
        let bytes = read_bounded(root, directories, name, INPUT_LIMIT).ok()??;
        if bytes != file["content"].as_str()?.as_bytes() {
            return None;
        }
        sources.push((components, source));
    }
    let inspect = || {
        assess_control_attestation_sql(
            root,
            &capture,
            &git.0,
            read_checkpointed_index_health_snapshot(root).ok()?,
        )
    };
    let observed = inspect()?;
    if semctx_verification_state_native::capture_recordable_git_observation(root).ok()? != git
        || semctx_sql_index::capture(root).ok()? != capture
        || inspect().as_ref() != Some(&observed)
        || !no_authority_inputs()
        || read_bounded(root, WORKSPACE, "config.json", INPUT_LIMIT).ok()?? != config_bytes
    {
        return None;
    }
    semctx_sql_index::revalidate_setup_inputs(root, &capture).ok()?;
    for (components, held) in &sources {
        let (name, directories) = components.split_last()?;
        held.revalidate(root, directories, name).ok()?;
    }
    config.revalidate(root, WORKSPACE, "config.json").ok()?;
    database.revalidate(root, WORKSPACE, "semctx.db").ok()?;
    semctx_index_snapshot::checkpointed_database_path(root).ok()?;
    no_authority_inputs().then_some(observed)
}

#[test]
fn windows_transition_final_inventory_refuses_late_ignored_sql() {
    let store = tempfile::tempdir().unwrap();
    let root = semctx_index_publication::canonical_repository_path(store.path()).unwrap();
    let workspace = root.join(".semctx");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(
        workspace.join("config.json"),
        include_str!("../../../../packages/core/src/config-defaults-v1.json"),
    )
    .unwrap();
    std::fs::write(root.join(".gitignore"), ".semctx/\nignored.sql\n").unwrap();
    std::fs::write(
        root.join("schema.sql"),
        "CREATE TABLE account (id integer);\n",
    )
    .unwrap();
    let git = |args: &[&str]| {
        let output = semctx_git_observation::git_object_output(&root, args, 4096).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "--template="]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["add", "--", ".gitignore", "schema.sql"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "seed",
    ]);
    let observed_git =
        semctx_verification_state_native::capture_recordable_git_observation(&root).unwrap();
    let capture = semctx_sql_index::capture(&root).unwrap();
    semctx_sql_index::revalidate_setup_inputs(&root, &capture).unwrap();
    let late = root.join("ignored.sql");
    std::fs::write(&late, "CREATE TABLE event (id integer);\n").unwrap();
    assert_eq!(
        semctx_verification_state_native::capture_recordable_git_observation(&root).unwrap(),
        observed_git
    );
    let error = semctx_sql_index::revalidate_setup_inputs(&root, &capture).unwrap_err();
    assert_eq!(
        error.to_string(),
        "setup source inputs changed before scaffold publication"
    );
    assert_eq!(
        std::fs::read_to_string(&late).unwrap(),
        "CREATE TABLE event (id integer);\n"
    );
}
