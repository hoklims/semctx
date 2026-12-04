use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::Path;

use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use semctx_index_write::FirstIndexWorkspace;
use serde_json::{Value, json};

use super::super::{
    Failure, assess_checkpointed_index, observe_empty_model, read_index, status_report,
    tool_version,
};
use crate::anchored_local_read::windows::{
    HeldRegular, read_bounded, resume_database::HeldDatabase,
};

const WORKSPACE: &[&str] = &[".semctx"];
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
}

impl TargetSqlObservation {
    pub(crate) fn read(root: &Path) -> Result<Self, Failure> {
        let anchor = FirstIndexWorkspace::from_root(root)?;
        let root = anchor.root_path();
        require_bounded_inventory(root)?;
        require_uninitialized_model(root)?;
        let database = HeldDatabase::open(root)?;
        let config = HeldRegular::open(root, WORKSPACE, "config.json").map_err(refused)?;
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
        let git = semctx_verification_state_native::capture_recordable_git_observation(root)?;
        if !git.1.is_empty() {
            return Err("expected a clean SQL target".into());
        }
        let sources = semctx_sql_index::capture(root)?;
        if sources["config"] != policy {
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
            let held = HeldRegular::open(root, directories, name).map_err(refused)?;
            let bytes = read_bounded(root, directories, name, LIMIT).map_err(refused)?;
            if bytes.as_deref() != file["content"].as_str().map(str::as_bytes) {
                return Err("held SQL source differs from inventory".into());
            }
            sql.push((parts.into_iter().map(str::to_owned).collect(), held));
        }
        if sql.is_empty() {
            return Err("missing target SQL sources".into());
        }
        let (snapshot, indexed) = database.read(root, || read_index(root))?;
        let version = tool_version().ok_or("missing tool version")?;
        let prepared =
            semctx_sql_index::prepare_index(root, &sources, &indexed.captured_at, &version)?;
        let (seal, _) = assess_checkpointed_index(snapshot, indexed, &prepared, &git.0)?;
        let status = status_report(seal)?;
        if status["verdict"] != "FRESH" {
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
        };
        observation.revalidate(observation.anchor.root_path())?;
        Ok(observation)
    }

    pub(crate) fn revalidate(&self, root: &Path) -> Result<(), Failure> {
        if root != self.anchor.root_path()
            || semctx_verification_state_native::capture_recordable_git_observation(root)?
                != self.git
        {
            return Err("target Git evidence changed".into());
        }
        require_bounded_inventory(root)?;
        semctx_sql_index::revalidate_ordinary_local(root, &self.sources)?;
        require_uninitialized_model(root)?;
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
        self.database.read(root, || Ok(()))
    }
}

fn require_uninitialized_model(root: &Path) -> Result<(), Failure> {
    let workspace = root.join(".semctx");
    for name in ["verification-state.json", "semantic", "working"] {
        if !workspace
            .join(name)
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return Err("target v3 or model exists outside first-proposal scope".into());
        }
    }
    observe_empty_model(root).map_err(|error| format!("{error:?}"))?;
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
