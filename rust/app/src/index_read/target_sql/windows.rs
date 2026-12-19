use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::Path;

use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use semctx_index_write::FirstIndexWorkspace;
use semctx_sql_index::PreparedIndex;
use serde_json::{Value, json};

use semctx_index_publication::observe_empty_model;

use super::super::baseline::{
    Failure, assess_checkpointed_index, check_baseline, optional_baseline, read_index,
    status_report, valid_baseline,
};
use crate::anchored_local_read::windows::{
    HeldRegular, read_bounded, resume_database::HeldDatabase,
};
use crate::index_v2_shared::tool_version;
use crate::report_output::OutputParent;

const WORKSPACE: &[&str] = &[".semctx"];
const BASELINE: &str = "verification-state.json";
const LIMIT: u64 = 1024 * 1024;
const REPARSE_POINT: u32 = 0x400;

pub(crate) struct TargetSqlObservation {
    pub(crate) status: Value,
    anchor: FirstIndexWorkspace,
    git: (Value, Vec<u8>),
    sources: Value,
    config: HeldRegular,
    config_bytes: Vec<u8>,
    sql: Vec<(Vec<String>, HeldRegular)>,
    database: HeldDatabase,
    model: WorkspaceModel,
    recording: Option<RecordedGeneration>,
}

pub(crate) fn trace_target_refusal(stage: &'static str) {
    if std::env::var_os("SEMCTX_WINDOWS_TARGET_TRACE").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        eprintln!("semctx-windows-target-refusal: {stage}");
    }
}

fn trace<T, E>(stage: &'static str, result: Result<T, E>) -> Result<T, E> {
    result.inspect_err(|_| trace_target_refusal(stage))
}

impl TargetSqlObservation {
    pub(crate) fn read(root: &Path) -> Result<Self, Failure> {
        let anchor = trace("anchor", FirstIndexWorkspace::from_root(root))?;
        let root = anchor.root_path();
        trace("inventory", require_bounded_inventory(root))?;
        let model = trace("model", WorkspaceModel::capture(root))?;
        let baseline = if absent(&root.join(".semctx").join(BASELINE)) {
            None
        } else {
            let held = HeldRegular::open(root, WORKSPACE, BASELINE).map_err(refused)?;
            let bytes =
                optional_baseline(root)?.ok_or("held target verification state disappeared")?;
            Some((held, bytes))
        };
        let database = trace("hold-database", HeldDatabase::open(root))?;
        let config = trace(
            "hold-config",
            HeldRegular::open(root, WORKSPACE, "config.json"),
        )
        .map_err(refused)?;
        let config_bytes = read_bounded(root, WORKSPACE, "config.json", LIMIT)
            .map_err(refused)?
            .ok_or("missing target configuration")?;
        let ConfigProjection::Parsed(projected) =
            project_config(std::str::from_utf8(&config_bytes)?)
        else {
            return Err("unsupported target configuration".into());
        };
        if projected.version() != ConfigVersion::V1 {
            return Err("expected SQL v1 configuration".into());
        }
        let mut policy = projected.into_json();
        policy["repositoryRoot"] = json!(root.to_str().ok_or("non-UTF-8 repository root")?);
        let git = trace(
            "git",
            semctx_verification_state_native::capture_recordable_git_observation(root),
        )?;
        if !git.1.is_empty() {
            trace_target_refusal("dirty-git");
            return Err("expected a clean SQL target".into());
        }
        if let Some((_, bytes)) = &baseline {
            valid_baseline(bytes)?;
            check_baseline(Some(bytes), &git.0).map_err(|_| StaleTargetBaseline)?;
        }
        let sources = trace("capture-sql", semctx_sql_index::capture(root))?;
        if sources["config"] != policy {
            trace_target_refusal("config-mismatch");
            return Err("observed configuration differs from held input".into());
        }
        let mut sql = Vec::new();
        for file in sources["files"]
            .as_array()
            .ok_or("missing target SQL files")?
        {
            let path = file["relPath"].as_str().ok_or("missing target SQL path")?;
            if !path.ends_with(".sql") {
                return Err("expected ordinary SQL target files".into());
            }
            let parts = path.split('/').collect::<Vec<_>>();
            let (name, directories) = parts.split_last().ok_or("missing target SQL path")?;
            let held =
                trace("hold-sql", HeldRegular::open(root, directories, name)).map_err(refused)?;
            let bytes = read_bounded(root, directories, name, LIMIT).map_err(refused)?;
            if bytes.as_deref() != file["content"].as_str().map(str::as_bytes) {
                return Err("held SQL source differs from inventory".into());
            }
            sql.push((parts.into_iter().map(str::to_owned).collect(), held));
        }
        if sql.is_empty() {
            return Err("missing target SQL sources".into());
        }
        let (snapshot, indexed) = trace("read-index", database.read(root, || read_index(root)))?;
        let version = tool_version().ok_or("missing tool version")?;
        let prepared = trace(
            "prepare-index",
            semctx_sql_index::prepare_index(root, &sources, &indexed.captured_at, &version),
        )?;
        let (seal, _) = trace(
            "assess-index",
            assess_checkpointed_index(snapshot, indexed, &prepared, &git.0),
        )?;
        let status = status_report(seal)?;
        if status["verdict"] != "FRESH" {
            trace_target_refusal("stale-index");
            return Err("expected a bound FRESH SQL generation".into());
        }
        let observation = Self {
            status,
            anchor,
            git,
            sources,
            config,
            config_bytes,
            sql,
            database,
            model,
            recording: baseline.map(|(held, bytes)| RecordedGeneration {
                held,
                bytes,
                prepared,
            }),
        };
        trace(
            "initial-revalidation",
            observation.revalidate(observation.anchor.root_path()),
        )?;
        Ok(observation)
    }

    pub(crate) fn revalidate(&self, root: &Path) -> Result<(), Failure> {
        if root != self.anchor.root_path()
            || semctx_verification_state_native::capture_recordable_git_observation(root)?
                != self.git
        {
            return Err("target Git evidence changed".into());
        }
        if let Some(recording) = &self.recording {
            let (snapshot, indexed) = self.database.read(root, || read_index(root))?;
            let (seal, _) =
                assess_checkpointed_index(snapshot, indexed, &recording.prepared, &self.git.0)?;
            if status_report(seal)? != self.status {
                return Err("target recorded SQLite generation changed".into());
            }
        }
        require_bounded_inventory(root)?;
        semctx_sql_index::revalidate_ordinary_local(root, &self.sources)?;
        self.model.revalidate(root)?;
        self.config
            .revalidate(root, WORKSPACE, "config.json")
            .map_err(refused)?;
        if read_bounded(root, WORKSPACE, "config.json", LIMIT)
            .map_err(refused)?
            .as_deref()
            != Some(self.config_bytes.as_slice())
        {
            return Err("target configuration changed".into());
        }
        for (parts, held) in &self.sql {
            let (name, directories) = parts.split_last().ok_or("missing held SQL path")?;
            let directories = directories.iter().map(String::as_str).collect::<Vec<_>>();
            held.revalidate(root, &directories, name).map_err(refused)?;
        }
        if let Some(recording) = &self.recording {
            recording
                .held
                .revalidate(root, WORKSPACE, BASELINE)
                .map_err(refused)?;
            if optional_baseline(root)?.as_deref() != Some(recording.bytes.as_slice()) {
                return Err("target verification state changed".into());
            }
        } else {
            require_absent(&root.join(".semctx").join(BASELINE))?;
        }
        self.database.read(root, || Ok(()))
    }
}

struct RecordedGeneration {
    held: HeldRegular,
    bytes: Vec<u8>,
    prepared: PreparedIndex,
}

#[derive(Debug)]
pub(crate) struct StaleTargetBaseline;

impl std::fmt::Display for StaleTargetBaseline {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("target verification state hashes changed")
    }
}

impl std::error::Error for StaleTargetBaseline {}

const SEMANTIC: &[&str] = &[".semctx", "semantic"];
const SCAFFOLD: [&str; 6] = [
    "assumptions.sem",
    "decisions.sem",
    "evidence.sem",
    "goals.sem",
    "invariants.sem",
    "unknowns.sem",
];

enum WorkspaceModel {
    Uninitialized,
    Scaffold {
        changes: OutputParent,
        working: OutputParent,
        files: Vec<HeldRegular>,
    },
}

impl WorkspaceModel {
    fn capture(root: &Path) -> Result<Self, Failure> {
        let workspace = root.join(".semctx");
        let semantic = workspace.join("semantic");
        let working = workspace.join("working");
        let observed = if absent(&semantic) && absent(&working) {
            Self::Uninitialized
        } else {
            let changes = OutputParent::open(&semantic.join("changes")).map_err(refused)?;
            let working = OutputParent::open(&working).map_err(refused)?;
            let files = SCAFFOLD
                .into_iter()
                .map(|name| HeldRegular::open(root, SEMANTIC, name).map_err(refused))
                .collect::<Result<Vec<_>, _>>()?;
            Self::Scaffold {
                changes,
                working,
                files,
            }
        };
        observed.revalidate(root)?;
        Ok(observed)
    }

    fn revalidate(&self, root: &Path) -> Result<(), Failure> {
        let workspace = root.join(".semctx");
        match self {
            Self::Uninitialized => {
                require_absent(&workspace.join("semantic"))?;
                require_absent(&workspace.join("working"))?;
            }
            Self::Scaffold {
                changes,
                working,
                files,
            } => {
                changes.revalidate().map_err(refused)?;
                working.revalidate().map_err(refused)?;
                for (file, name) in files.iter().zip(SCAFFOLD) {
                    file.revalidate(root, SEMANTIC, name).map_err(refused)?;
                }
            }
        }
        observe_empty_model(root).map_err(refused)?;
        Ok(())
    }
}

fn absent(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn require_absent(path: &Path) -> Result<(), Failure> {
    if !absent(path) {
        return Err("target v3 or model exists outside first-proposal scope".into());
    }
    Ok(())
}

#[test]
fn windows_target_setup_scaffold_refuses_late_model_entries() -> Result<(), Failure> {
    use std::fs;

    let fixture = tempfile::tempdir()?;
    let root = semctx_index_publication::canonical_repository_path(fixture.path())?;
    let workspace = root.join(".semctx");
    let semantic = workspace.join("semantic");
    let changes = semantic.join("changes");
    let working = workspace.join("working");
    fs::create_dir_all(&changes)?;
    fs::create_dir(&working)?;
    for name in SCAFFOLD {
        fs::write(semantic.join(name), "# setup fixture\n")?;
    }
    let model = WorkspaceModel::capture(&root)?;
    let targets = semantic.join("targets");
    fs::create_dir(&targets)?;
    assert!(model.revalidate(&root).is_err());
    fs::remove_dir(&targets)?;
    for path in [
        semantic.join("unexpected.sem"),
        working.join("active-change.sem"),
        changes.join("change.example.sem"),
    ] {
        fs::write(&path, "late input")?;
        assert!(model.revalidate(&root).is_err(), "{}", path.display());
        assert_eq!(fs::read_to_string(&path)?, "late input");
        fs::remove_file(&path)?;
        model.revalidate(&root)?;
    }
    Ok(())
}

fn require_bounded_inventory(root: &Path) -> Result<(), Failure> {
    let ordinary_file = |metadata: &std::fs::Metadata| {
        metadata.is_file() && metadata.file_attributes() & REPARSE_POINT == 0
    };
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or("non-UTF-8 inventory entry")?;
        let metadata = entry.path().symlink_metadata()?;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return Err("target inventory contains a reparse point".into());
        }
        match name {
            ".git" | ".semctx" if metadata.is_dir() => (),
            ".gitignore" if ordinary_file(&metadata) => (),
            "src" if metadata.is_dir() => {
                for file in std::fs::read_dir(entry.path())? {
                    let file = file?;
                    if !file
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.ends_with(".sql"))
                        || !ordinary_file(&file.path().symlink_metadata()?)
                    {
                        return Err("unsupported target src inventory".into());
                    }
                }
            }
            _ if name.ends_with(".sql") && ordinary_file(&metadata) => (),
            _ => return Err("unsupported target root inventory".into()),
        }
    }
    Ok(())
}

fn refused(refusal: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("target input refused: {refusal:?}"))
}
