use super::{
    Companion, Failure, bind_head_sources, compose, prepare_composed, project_companion_config,
    recording_input, verify_generation,
};
use crate::anchored_local_read::windows::{HeldRegular, Refusal, read_bounded};
use crate::index_record::require_sql_journals_absent;
use semctx_git_observation::git_object_output;
use semctx_index_snapshot::read_held_immutable_index;
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_verification_state_native::{
    capture_baseline, capture_clean_git_state, verification_state_bytes,
};
use serde_json::{Value, json};
use std::io;
use std::path::Path;

const WORKSPACE: &[&str] = &[".semctx"];
const CONFIG: &str = "config.json";
const DATABASE: &str = "semctx.db";
const MANIFEST: &str = "pyproject.toml";
const PYTHON: &str = "main.py";

pub(crate) struct ReadAssessment {
    pub(crate) status: Value,
    pub(crate) plane: Value,
}

struct Input {
    held: HeldRegular,
    bytes: Vec<u8>,
}

impl Input {
    fn open(root: &Path, directories: &[&str], name: &str) -> Result<Self, Failure> {
        let held = HeldRegular::open(root, directories, name).map_err(refusal)?;
        let bytes = read_bounded(root, directories, name, 1024 * 1024)
            .map_err(refusal)?
            .ok_or("missing held mixed Windows input")?;
        held.revalidate(root, directories, name).map_err(refusal)?;
        Ok(Self { held, bytes })
    }

    fn require_current(
        &self,
        root: &Path,
        directories: &[&str],
        name: &str,
    ) -> Result<(), Failure> {
        let bytes = read_bounded(root, directories, name, 1024 * 1024).map_err(refusal)?;
        if bytes.as_deref() != Some(self.bytes.as_slice()) {
            return Err("mixed Windows input changed during observation".into());
        }
        Ok(self
            .held
            .revalidate(root, directories, name)
            .map_err(refusal)?)
    }

    fn text(&self) -> Result<&str, Failure> {
        Ok(std::str::from_utf8(&self.bytes)?)
    }
}

fn refusal(reason: Refusal) -> io::Error {
    io::Error::other(format!("mixed Windows held input refused: {reason:?}"))
}

fn exact_names(root: &Path, mut expected: Vec<&str>) -> Result<(), Failure> {
    let mut names = std::fs::read_dir(root)?
        .take(expected.len() + 1)
        .map(|entry| {
            entry?
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("invalid mixed Windows input name"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    expected.sort_unstable();
    names.sort_unstable();
    if names != expected {
        return Err("unsupported mixed Windows path inventory".into());
    }
    Ok(())
}

pub(crate) fn assess_index_read(root: &Path, version: &str) -> Result<ReadAssessment, Failure> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let root = anchor.root_path();
    if semctx_index_publication::canonical_repository_path(root)? != root {
        return Err("expected canonical mixed Windows root".into());
    }
    require_sql_journals_absent(root)?;
    let git_config = Input::open(root, &[".git"], "config")?;
    let git_index = HeldRegular::open(root, &[".git"], "index").map_err(refusal)?;
    let exclude = Input::open(root, &[".git", "info"], "exclude")?;
    if exclude.bytes != b"/.semctx/\n" {
        return Err("unsupported mixed Windows workspace ignore".into());
    }
    let require_git_directory = || -> Result<(), Failure> {
        for args in [
            &["rev-parse", "--absolute-git-dir"][..],
            &["rev-parse", "--path-format=absolute", "--git-common-dir"][..],
        ] {
            let path = git_object_output(root, args, 4096)?;
            if !path.status.success()
                || !path.stderr.is_empty()
                || semctx_index_publication::canonical_repository_path(Path::new(
                    std::str::from_utf8(&path.stdout)?.trim_end_matches(['\r', '\n']),
                ))? != root.join(".git")
            {
                return Err("unsupported mixed Windows Git directory".into());
            }
        }
        Ok(())
    };
    require_git_directory()?;
    let config_file = Input::open(root, WORKSPACE, CONFIG)?;
    let companion = Companion::from_config(&config_file.bytes)?;
    if companion == Companion::SQL {
        return Err("mixed Windows read requires a selected Markdown document".into());
    }
    let require_inventory = || -> Result<(), Failure> {
        exact_names(
            root,
            vec![".git", ".semctx", companion.path, PYTHON, MANIFEST],
        )?;
        exact_names(
            &root.join(".semctx"),
            vec![CONFIG, DATABASE, "verification-state.json"],
        )
    };
    require_inventory()?;
    let config = project_companion_config(root, companion, &config_file.bytes)?;
    let document = Input::open(root, &[], companion.path)?;
    let python = Input::open(root, &[], PYTHON)?;
    let manifest = Input::open(root, &[], MANIFEST)?;
    let baseline = capture_baseline(root)?;
    let database = HeldRegular::open(root, WORKSPACE, DATABASE).map_err(refusal)?;
    let header = database.read_prefix(20).map_err(refusal)?;
    if &header[..16] != b"SQLite format 3\0" || header[18..] != [1, 1] {
        return Err("mixed Windows database is not checkpointed".into());
    }
    let read_generation = || -> Result<_, Failure> {
        require_sql_journals_absent(root)?;
        database
            .revalidate(root, WORKSPACE, DATABASE)
            .map_err(refusal)?;
        let generation = read_held_immutable_index(root, read_checkpointed_generation)?;
        database
            .revalidate(root, WORKSPACE, DATABASE)
            .map_err(refusal)?;
        require_sql_journals_absent(root)?;
        Ok(generation)
    };
    let git = capture_clean_git_state(root)?;
    bind_head_sources(
        root,
        &git,
        vec![
            (companion.path, &document.bytes),
            (PYTHON, &python.bytes),
            (MANIFEST, &manifest.bytes),
        ],
    )?;
    let generation = read_generation()?;
    let at = generation
        .0
        .get("indexed_at")
        .filter(|text| crate::index_read::canonical_recorded_time(text))
        .ok_or("unsupported mixed index timestamp")?
        .clone();
    let combined = compose(
        &config,
        companion,
        document.text()?,
        python.text()?,
        Some(manifest.text()?),
    )?;
    let expected = prepare_composed(root, &combined, &git, &at, version)?;
    let rows = verify_generation(generation, &expected)?;
    let report = semctx_verify_diff::compute_globs_v2_clean_diff(&[], &rows, &config)?;
    let state = recording_input(&git, &git, &git, &report, &at);
    if report["verdict"] != "PASS" || verification_state_bytes(&state)? != baseline.bytes() {
        return Err("unsupported mixed verification baseline".into());
    }
    if capture_clean_git_state(root)? != git {
        return Err("mixed Windows Git inputs changed during reading".into());
    }
    require_git_directory()?;
    verify_generation(read_generation()?, &expected)?;
    git_config.require_current(root, &[".git"], "config")?;
    git_index
        .revalidate(root, &[".git"], "index")
        .map_err(refusal)?;
    exclude.require_current(root, &[".git", "info"], "exclude")?;
    config_file.require_current(root, WORKSPACE, CONFIG)?;
    document.require_current(root, &[], companion.path)?;
    python.require_current(root, &[], PYTHON)?;
    manifest.require_current(root, &[], MANIFEST)?;
    require_inventory()?;
    baseline.revalidate(root)?;
    database
        .revalidate(root, WORKSPACE, DATABASE)
        .map_err(refusal)?;
    require_sql_journals_absent(root)?;
    let plane = serde_json::from_str(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .ok_or("missing mixed Plane-A index")?,
    )?;
    let status = crate::index_read::status_report(expected.seal)?;
    if status["verdict"] != "FRESH" {
        return Err("expected fresh mixed index".into());
    }
    Ok(ReadAssessment { status, plane })
}
