use super::windows_read::{CONFIG, Checkpoint, DATABASE, Inputs};
use super::{Failure, recording_input, verify_generation};
use crate::index_record::types::{
    ISO_MILLISECONDS, Outcome, STATE_PATH, index_payload, index_snapshot, recorded_outcome,
};
use crate::index_v2_shared::require_sql_journals_absent;
use semctx_index_write::FirstIndexWorkspace;
use semctx_verification_state_native::{capture_clean_git_state, publish_first_if};
use serde_json::json;
use std::ffi::OsString;
use std::io;
use std::path::Path;

pub(in crate::index_record) fn run(args: &[OsString]) -> Option<Outcome> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = semctx_cli_args::parse_args(&utf8);
    if parsed.positionals() != ["index"]
        || !parsed.duplicate_flags().is_empty()
        || !parsed.flag_bool("record")
        || !parsed
            .flags()
            .iter()
            .all(|(name, _)| matches!(*name, "record" | "json") && parsed.flag_bool(name))
    {
        return None;
    }
    let anchor = FirstIndexWorkspace::from_current_dir().ok()?;
    record(&anchor, parsed.flag_bool("json"), || Ok(())).ok()
}

fn stage_name<'a>(root: &Path, stage: &'a Path) -> Result<&'a str, Failure> {
    if stage.parent() != Some(root.join(".semctx").as_path()) {
        return Err("unsupported mixed Windows staging directory".into());
    }
    stage
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "invalid mixed Windows staging name".into())
}

fn record(
    anchor: &FirstIndexWorkspace,
    as_json: bool,
    after_publish: impl FnOnce() -> Result<(), Failure>,
) -> Result<Outcome, Failure> {
    let root = anchor.root_path();
    let destination = root.join(STATE_PATH);
    require_sql_journals_absent(root)?;
    let inputs = Inputs::open(root, &[CONFIG])?;
    let git = capture_clean_git_state(root)?;
    inputs.bind_head(&git)?;
    let require_head = inputs.hold_first_head(&git)?;
    let at = time::OffsetDateTime::now_utc().format(ISO_MILLISECONDS)?;
    let version = crate::index_v2_shared::tool_version().ok_or("missing Semctx tool version")?;
    let prepared = inputs.prepare(&git, &at, &version)?;
    let payload = index_payload(&prepared, json!(1))?;
    let snapshot = index_snapshot(&prepared)?;

    let mut staged_id = None;
    anchor.publish_first_with_identity_if(&snapshot, |stage, identity| {
        inputs.require_git(&git)?;
        inputs.require_local(&[CONFIG, stage_name(root, stage)?])?;
        require_head()?;
        require_sql_journals_absent(root)?;
        staged_id = Some(identity);
        Ok(())
    })?;

    let verification = || -> Result<_, Failure> {
        after_publish()?;
        let database = Checkpoint::hold(root)?;
        database.require_file_id(staged_id.ok_or("missing staged mixed Windows identity")?)?;
        let rows = verify_generation(database.read()?, &prepared)?;
        let report = inputs.clean_report(&rows)?;
        if report["verdict"] != "PASS" {
            return Err("mixed clean verification did not pass".into());
        }
        let input = recording_input(&git, &git, &git, &report, &at);
        publish_first_if(root, &input, |stage| {
            let validate = || -> Result<(), Failure> {
                inputs.require_git(&git)?;
                verify_generation(database.read()?, &prepared)?;
                inputs.require_local(&[CONFIG, DATABASE, stage_name(root, stage)?])?;
                require_head()?;
                database.require_current()
            };
            validate().map_err(|error| io::Error::other(error.to_string()))
        })?;
        Ok(report)
    };
    Ok(recorded_outcome(
        verification(),
        payload,
        destination,
        as_json,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn first_record_refuses_same_bytes_at_a_different_published_file_id() {
        let directory = tempfile::tempdir().unwrap();
        let root = semctx_index_publication::canonical_repository_path(directory.path()).unwrap();
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-c")
                .arg("maintenance.auto=false")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--template=", "--object-format=sha1", "-qb", "main"]);
        fs::create_dir_all(root.join(".git/info")).unwrap();
        fs::write(root.join(".git/info/exclude"), "/.semctx/\n").unwrap();
        git(&["config", "core.autocrlf", "false"]);
        git(&["config", "diff.autoRefreshIndex", "false"]);
        let mut config: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../packages/core/src/config-defaults-v1.json"
        ))
        .unwrap();
        config["version"] = json!(2);
        config["selectionMode"] = json!("globs-v1");
        config["docsDirs"] = json!([]);
        config["include"] = json!(["**/*.md", "**/*.py"]);
        config["languages"] = json!({"typescript":"off","python":"on","markdown":"on","sql":"off"});
        fs::write(workspace.join(CONFIG), config.to_string()).unwrap();
        fs::write(root.join("main.py"), "def answer():\n    return 40\n").unwrap();
        fs::write(root.join("README.md"), "# Example\n\nProject notes.\n").unwrap();
        fs::write(
            root.join("pyproject.toml"),
            "[project]\nname = \"fixture\"\nversion = \"1.0.0\"\ndescription = \"Example Python package\"\n",
        )
        .unwrap();
        git(&["add", "-f", "--", "main.py", "README.md", "pyproject.toml"]);
        git(&[
            "-c",
            "core.hooksPath=.git/no-hooks",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "base",
        ]);
        let git_index = root.join(".git/index");
        let before_git = fs::read(&git_index).unwrap();
        let database = workspace.join(DATABASE);
        let original = root.join(".git/original-mixed-index");
        let anchor = FirstIndexWorkspace::from_root(&root).unwrap();
        let outcome = record(&anchor, true, || {
            fs::rename(&database, &original)?;
            fs::copy(&original, &database)?;
            assert_eq!(fs::read(&original)?, fs::read(&database)?);
            Ok(())
        })
        .unwrap();
        let Outcome::Rebuilt(message) = outcome else {
            panic!("expected index publication without verification");
        };
        assert_eq!(message, "mixed Windows held input refused: Changed");
        assert_eq!(fs::read(&original).unwrap(), fs::read(&database).unwrap());
        assert_eq!(fs::read(git_index).unwrap(), before_git);
        assert!(
            fs::symlink_metadata(root.join(STATE_PATH))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        );
        require_sql_journals_absent(&root).unwrap();
        let mut names = fs::read_dir(workspace)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, [CONFIG, DATABASE]);
    }
}
