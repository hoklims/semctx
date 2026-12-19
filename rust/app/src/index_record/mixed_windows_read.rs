use super::PreparedIndex;
use super::{
    Companion, Failure, bind_head_sources, compose, prepare_composed, project_companion_config,
    recording_input, verify_generation,
};
use crate::anchored_local_read::windows::{HeldRegular, Refusal, read_bounded};
use crate::index_v2_shared::require_sql_journals_absent;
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
pub(super) const CONFIG: &str = "config.json";
pub(super) const DATABASE: &str = "semctx.db";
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

pub(super) struct Inputs<'a> {
    root: &'a Path,
    companion: Companion,
    git_config: Input,
    git_index: HeldRegular,
    exclude: Input,
    config_file: Input,
    document: Input,
    python: Input,
    manifest: Input,
    config: Value,
}

impl<'a> Inputs<'a> {
    pub(super) fn open(root: &'a Path, workspace_names: &[&str]) -> Result<Self, Failure> {
        if semctx_index_publication::canonical_repository_path(root)? != root {
            return Err("expected canonical mixed Windows root".into());
        }
        let git_config = Input::open(root, &[".git"], "config")?;
        let git_index = HeldRegular::open(root, &[".git"], "index").map_err(refusal)?;
        let exclude = Input::open(root, &[".git", "info"], "exclude")?;
        if exclude.bytes != b"/.semctx/\n" {
            return Err("unsupported mixed Windows workspace ignore".into());
        }
        require_git_directory(root)?;
        let config_file = Input::open(root, WORKSPACE, CONFIG)?;
        let companion = Companion::from_config(&config_file.bytes)?;
        if companion == Companion::SQL {
            return Err("mixed Windows requires a selected Markdown document".into());
        }
        exact_names(
            root,
            vec![".git", ".semctx", companion.path, PYTHON, MANIFEST],
        )?;
        exact_names(&root.join(".semctx"), workspace_names.to_vec())?;
        let config = project_companion_config(root, companion, &config_file.bytes)?;
        let document = Input::open(root, &[], companion.path)?;
        let python = Input::open(root, &[], PYTHON)?;
        let manifest = Input::open(root, &[], MANIFEST)?;
        Ok(Self {
            root,
            companion,
            git_config,
            git_index,
            exclude,
            config_file,
            document,
            python,
            manifest,
            config,
        })
    }

    #[cfg(feature = "windows-python-markdown-first-record-proof")]
    pub(super) fn hold_first_head(
        &self,
        git: &Value,
    ) -> Result<impl Fn() -> Result<(), Failure> + use<'a>, Failure> {
        let root = self.root;
        let symbolic = Input::open(root, &[".git"], "HEAD")?;
        let branch = Input::open(root, &[".git", "refs", "heads"], "main")?;
        let commit = super::text(git, "headCommit")?;
        if symbolic.text()? != "ref: refs/heads/main\n"
            || branch.text()?.strip_suffix('\n') != Some(commit)
        {
            return Err("unsupported mixed Windows first-record HEAD".into());
        }
        Ok(move || {
            symbolic.require_current(root, &[".git"], "HEAD")?;
            branch.require_current(root, &[".git", "refs", "heads"], "main")
        })
    }

    pub(super) fn bind_head(&self, git: &Value) -> Result<(), Failure> {
        bind_head_sources(
            self.root,
            git,
            vec![
                (self.companion.path, &self.document.bytes),
                (PYTHON, &self.python.bytes),
                (MANIFEST, &self.manifest.bytes),
            ],
        )
    }

    pub(super) fn prepare(
        &self,
        git: &Value,
        at: &str,
        version: &str,
    ) -> Result<PreparedIndex, Failure> {
        let combined = compose(
            &self.config,
            self.companion,
            self.document.text()?,
            self.python.text()?,
            Some(self.manifest.text()?),
        )?;
        prepare_composed(self.root, &combined, git, at, version)
    }

    pub(super) fn clean_report(&self, rows: &Value) -> Result<Value, Failure> {
        Ok(semctx_verify_diff::compute_globs_v2_clean_diff(
            &[],
            rows,
            &self.config,
        )?)
    }

    pub(super) fn require_git(&self, expected: &Value) -> Result<(), Failure> {
        if capture_clean_git_state(self.root)? != *expected {
            return Err("mixed Windows Git inputs changed during observation".into());
        }
        require_git_directory(self.root)
    }

    pub(super) fn require_local(&self, workspace_names: &[&str]) -> Result<(), Failure> {
        let root = self.root;
        self.git_config.require_current(root, &[".git"], "config")?;
        self.git_index
            .revalidate(root, &[".git"], "index")
            .map_err(refusal)?;
        self.exclude
            .require_current(root, &[".git", "info"], "exclude")?;
        self.config_file.require_current(root, WORKSPACE, CONFIG)?;
        self.document
            .require_current(root, &[], self.companion.path)?;
        self.python.require_current(root, &[], PYTHON)?;
        self.manifest.require_current(root, &[], MANIFEST)?;
        exact_names(
            root,
            vec![".git", ".semctx", self.companion.path, PYTHON, MANIFEST],
        )?;
        exact_names(&root.join(".semctx"), workspace_names.to_vec())
    }
}

fn require_git_directory(root: &Path) -> Result<(), Failure> {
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
}

pub(super) struct Checkpoint<'a> {
    root: &'a Path,
    database: HeldRegular,
}

impl<'a> Checkpoint<'a> {
    pub(super) fn hold(root: &'a Path) -> Result<Self, Failure> {
        require_sql_journals_absent(root)?;
        let database = HeldRegular::open(root, WORKSPACE, DATABASE).map_err(refusal)?;
        let header = database.read_prefix(20).map_err(refusal)?;
        if &header[..16] != b"SQLite format 3\0" || header[18..] != [1, 1] {
            return Err("mixed Windows database is not checkpointed".into());
        }
        let held = Self { root, database };
        held.require_current()?;
        Ok(held)
    }

    #[cfg(feature = "windows-python-markdown-first-record-proof")]
    pub(super) fn require_file_id(&self, expected: (u64, [u8; 16])) -> Result<(), Failure> {
        Ok(self.database.require_file_id(expected).map_err(refusal)?)
    }

    pub(super) fn read(
        &self,
    ) -> Result<
        (
            std::collections::BTreeMap<String, String>,
            semctx_index_write::IndexRows,
        ),
        Failure,
    > {
        self.require_current()?;
        let generation = read_held_immutable_index(self.root, read_checkpointed_generation)?;
        self.require_current()?;
        Ok(generation)
    }

    pub(super) fn require_current(&self) -> Result<(), Failure> {
        self.database
            .revalidate(self.root, WORKSPACE, DATABASE)
            .map_err(refusal)?;
        Ok(require_sql_journals_absent(self.root)?)
    }
}

pub(crate) fn assess_index_read(root: &Path, version: &str) -> Result<ReadAssessment, Failure> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    let root = anchor.root_path();
    let workspace_names = [CONFIG, DATABASE, "verification-state.json"];
    require_sql_journals_absent(root)?;
    let inputs = Inputs::open(root, &workspace_names)?;
    let baseline = capture_baseline(root)?;
    let database = Checkpoint::hold(root)?;
    let git = capture_clean_git_state(root)?;
    inputs.bind_head(&git)?;
    let generation = database.read()?;
    let at = generation
        .0
        .get("indexed_at")
        .filter(|text| crate::index_v2_shared::canonical_recorded_time(text))
        .ok_or("unsupported mixed index timestamp")?
        .clone();
    let expected = inputs.prepare(&git, &at, version)?;
    let rows = verify_generation(generation, &expected)?;
    let report = inputs.clean_report(&rows)?;
    let state = recording_input(&git, &git, &git, &report, &at);
    if report["verdict"] != "PASS" || verification_state_bytes(&state)? != baseline.bytes() {
        return Err("unsupported mixed verification baseline".into());
    }
    inputs.require_git(&git)?;
    verify_generation(database.read()?, &expected)?;
    inputs.require_local(&workspace_names)?;
    baseline.revalidate(root)?;
    database.require_current()?;
    let plane = serde_json::from_str(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .ok_or("missing mixed Plane-A index")?,
    )?;
    let status = crate::index_read::baseline::status_report(expected.seal)?;
    if status["verdict"] != "FRESH" {
        return Err("expected fresh mixed index".into());
    }
    Ok(ReadAssessment { status, plane })
}
