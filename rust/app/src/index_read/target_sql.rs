use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, openat, statat};
use semctx_index_publication::TargetSemanticRead;
use serde_json::Value;

use super::{
    Failure, assess_checkpointed_index, check_baseline, observe_empty_model, optional_baseline,
    prepare_observed_sql, read_index, status_report, tool_version,
};
use crate::anchored_local_read::{open_nofollow_directory_chain, same_node, same_snapshot};

pub(crate) struct TargetSqlObservation {
    pub(crate) status: Value,
    git: (Value, Vec<u8>),
    sources: Value,
    baseline: Option<Vec<u8>>,
    model: Option<TargetSemanticRead>,
    database: Database,
}

impl TargetSqlObservation {
    pub(crate) fn read(root: &Path) -> Result<Self, Failure> {
        let version = tool_version().ok_or("missing tool version")?;
        let database = Database::capture(root)?;
        let git = semctx_verification_state_native::capture_recordable_git_observation(root)?;
        let sources = semctx_sql_index::capture(root)?;
        let baseline = optional_baseline(root)?;
        check_baseline(baseline.as_deref(), &git.0)?;
        let (snapshot, indexed) = read_index(root)?;
        database.revalidate(root)?;
        let model = TargetSemanticRead::observe(root).ok();
        let prepared = prepare_observed_sql(root, &sources, &indexed, &version, model.as_ref())?;
        let (seal, _) = assess_checkpointed_index(snapshot, indexed, &prepared, &git.0)?;
        let status = status_report(seal)?;
        let observation = Self {
            status,
            git,
            sources,
            baseline,
            model,
            database,
        };
        observation.revalidate(root)?;
        Ok(observation)
    }

    pub(crate) fn revalidate(&self, root: &Path) -> Result<(), Failure> {
        if semctx_verification_state_native::capture_recordable_git_observation(root)? != self.git
            || semctx_sql_index::capture(root)? != self.sources
            || optional_baseline(root)? != self.baseline
        {
            return Err("target source observations changed".into());
        }
        let model_matches = match &self.model {
            Some(model) => model.still_matches(root),
            None => observe_empty_model(root).is_ok(),
        };
        if !model_matches {
            return Err("target semantic inputs changed".into());
        }
        self.database.revalidate(root)
    }
}

struct Database {
    chain: Vec<OwnedFd>,
    descriptor: OwnedFd,
    status: Stat,
}

impl Database {
    fn capture(root: &Path) -> Result<Self, Failure> {
        let chain = open_nofollow_directory_chain(&root.join(".semctx"))?;
        let workspace = chain.last().ok_or("missing target workspace")?;
        let named = statat(workspace, "semctx.db", AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(named.st_mode) != FileType::RegularFile || named.st_nlink != 1 {
            return Err("unsupported target database identity".into());
        }
        let descriptor = openat(
            workspace,
            "semctx.db",
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?;
        let status = fstat(&descriptor)?;
        if FileType::from_raw_mode(status.st_mode) != FileType::RegularFile || status.st_nlink != 1
        {
            return Err("unsupported target database identity".into());
        }
        let result = Self {
            chain,
            descriptor,
            status,
        };
        result.revalidate(root)?;
        Ok(result)
    }

    fn revalidate(&self, root: &Path) -> Result<(), Failure> {
        semctx_index_snapshot::checkpointed_database_path(root)
            .map_err(|error| format!("{error:?}"))?;
        let current = open_nofollow_directory_chain(&root.join(".semctx"))?;
        if self.chain.len() != current.len()
            || !self.chain.iter().zip(&current).all(|(held, actual)| {
                fstat(held)
                    .and_then(|held| fstat(actual).map(|actual| same_node(&held, &actual)))
                    .unwrap_or(false)
            })
        {
            return Err("target database workspace changed".into());
        }
        let workspace = current.last().ok_or("missing target workspace")?;
        let opened = fstat(&self.descriptor)?;
        let named = statat(workspace, "semctx.db", AtFlags::SYMLINK_NOFOLLOW)?;
        if !same_snapshot(&self.status, &opened) || !same_snapshot(&self.status, &named) {
            return Err("target database generation changed".into());
        }
        Ok(())
    }
}
